'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const http = require('node:http');

const { createIndexerServer } = require('../server');
const { EventStore } = require('../store');

function request(port, path, options = {}) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      {
        host: '127.0.0.1',
        port,
        path,
        method: options.method || 'GET',
        headers: options.headers || {},
      },
      (res) => {
        const chunks = [];
        res.on('data', (chunk) => chunks.push(chunk));
        res.on('end', () => {
          const body = Buffer.concat(chunks).toString('utf8');
          let json = null;
          try {
            json = JSON.parse(body);
          } catch {
            json = null;
          }
          resolve({ status: res.statusCode, headers: res.headers, body, json });
        });
      }
    );
    req.on('error', reject);
    if (options.body) req.write(options.body);
    req.end();
  });
}

function openSse(port, path) {
  return new Promise((resolve, reject) => {
    const req = http.request(
      { host: '127.0.0.1', port, path, method: 'GET', headers: { Accept: 'text/event-stream' } },
      (res) => {
        resolve({ req, res });
      }
    );
    req.on('error', reject);
    req.end();
  });
}

function makeEvent(overrides = {}) {
  return {
    id: overrides.id || `evt-${Math.random().toString(36).slice(2)}`,
    agreementId: overrides.agreementId || 'agreement-1',
    eventType: overrides.eventType || 'created',
    timestamp: overrides.timestamp || Date.now(),
    ledger: overrides.ledger || 1,
    data: overrides.data || {},
  };
}

async function startServer(overrides = {}) {
  const store = new EventStore();
  const ingester = {
    getStatus: () => ({
      running: true,
      lastLedger: 42,
      lastCursor: 'cursor-42',
      errors: 0,
    }),
    start: () => {},
    stop: () => {},
    ...(overrides.ingester || {}),
  };

  const server = createIndexerServer({
    store,
    ingester,
    ...overrides.options,
  });

  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();

  return {
    server,
    port,
    store,
    ingester,
    close: () =>
      new Promise((resolve) => {
        server.closeAllConnections?.();
        server.close(() => resolve());
      }),
  };
}

test('GET /health returns ok', async () => {
  const ctx = await startServer();
  try {
    const res = await request(ctx.port, '/health');
    assert.equal(res.status, 200);
    assert.ok(res.json);
    assert.equal(res.json.status, 'ok');
  } finally {
    await ctx.close();
  }
});

test('GET /events returns newest first and supports agreement filtering', async () => {
  const ctx = await startServer();
  try {
    ctx.store.append(makeEvent({ id: 'e1', agreementId: 'a1', timestamp: 1000 }));
    ctx.store.append(makeEvent({ id: 'e2', agreementId: 'a1', timestamp: 3000 }));
    ctx.store.append(makeEvent({ id: 'e3', agreementId: 'a2', timestamp: 2000 }));

    const res = await request(ctx.port, '/events');
    assert.equal(res.status, 200);
    assert.ok(Array.isArray(res.json.events));
    const ids = res.json.events.map((e) => e.id);
    assert.deepEqual(ids, ['e2', 'e3', 'e1']);

    const filtered = await request(ctx.port, '/events?agreementId=a1');
    assert.equal(filtered.status, 200);
    assert.deepEqual(
      filtered.json.events.map((e) => e.id),
      ['e2', 'e1']
    );
  } finally {
    await ctx.close();
  }
});

test('GET /events clamps limit values', async () => {
  const ctx = await startServer();
  try {
    for (let i = 0; i < 50; i += 1) {
      ctx.store.append(makeEvent({ id: `e${i}`, timestamp: 1000 + i }));
    }

    const negative = await request(ctx.port, '/events?limit=-1');
    assert.equal(negative.status, 200);
    assert.ok(Array.isArray(negative.json.events));
    assert.ok(negative.json.events.length > 0);
    assert.ok(negative.json.events.length <= 50);

    const huge = await request(ctx.port, '/events?limit=5000');
    assert.equal(huge.status, 200);
    assert.ok(Array.isArray(huge.json.events));
    assert.ok(huge.json.events.length <= 50);
  } finally {
    await ctx.close();
  }
});

test('GET /events rejects an invalid agreement ID', async () => {
  const ctx = await startServer();
  try {
    const res = await request(ctx.port, '/events?agreementId=not%20a%20valid%20id!');
    assert.ok(res.status >= 400 && res.status < 500, `expected 4xx, got ${res.status}`);
  } finally {
    await ctx.close();
  }
});

test('GET /agreements returns agreement IDs for a payer and payee', async () => {
  const ctx = await startServer();
  try {
    const payer = 'GPAYERADDRESS0000000000000000000000000000000000000000000';
    const payee = 'GPAYEEADDRESS0000000000000000000000000000000000000000000';

    ctx.store.append(
      makeEvent({
        id: 'e1',
        agreementId: 'a1',
        eventType: 'created',
        data: { payer, payee },
      })
    );
    ctx.store.append(
      makeEvent({
        id: 'e2',
        agreementId: 'a2',
        eventType: 'created',
        data: { payer, payee: 'GOTHERADDRESS0000000000000000000000000000000000000000000' },
      })
    );

    const byPayer = await request(ctx.port, `/agreements?address=${payer}`);
    assert.equal(byPayer.status, 200);
    assert.ok(byPayer.json);
    assert.ok(Array.isArray(byPayer.json.agreements));
    assert.deepEqual(byPayer.json.agreements.slice().sort(), ['a1', 'a2']);

    const byPayee = await request(ctx.port, `/agreements?address=${payee}`);
    assert.equal(byPayee.status, 200);
    assert.deepEqual(byPayee.json.agreements, ['a1']);
  } finally {
    await ctx.close();
  }
});

test('GET /agreements returns an empty list for an unknown address', async () => {
  const ctx = await startServer();
  try {
    const unknown = 'GUNKNOWNADDRESS00000000000000000000000000000000000000000';
    const res = await request(ctx.port, `/agreements?address=${unknown}`);
    assert.equal(res.status, 200);
    assert.ok(res.json);
    assert.deepEqual(res.json.agreements, []);
  } finally {
    await ctx.close();
  }
});

test('GET /agreements rejects a missing or invalid address', async () => {
  const ctx = await startServer();
  try {
    const missing = await request(ctx.port, '/agreements');
    assert.equal(missing.status, 400);

    const invalid = await request(ctx.port, '/agreements?address=not%20an%20address!');
    assert.equal(invalid.status, 400);
  } finally {
    await ctx.close();
  }
});

test('GET /stats returns store and ingester stats', async () => {
  const ctx = await startServer();
  try {
    ctx.store.append(makeEvent({ id: 'e1', agreementId: 'a1' }));
    ctx.store.append(makeEvent({ id: 'e2', agreementId: 'a2' }));

    const res = await request(ctx.port, '/stats');
    assert.equal(res.status, 200);
    assert.ok(res.json);
    assert.equal(res.json.totalEvents, 2);
    assert.ok(res.json.ingester);
    assert.equal(res.json.ingester.lastLedger, 42);
  } finally {
    await ctx.close();
  }
});

test('GET /stats reports totalLockedAmount from decoded payloads', async () => {
  const ctx = await startServer();
  try {
    ctx.store.append(
      makeEvent({
        id: 'e1',
        agreementId: 'a1',
        eventType: 'milestone_created',
        data: { milestone_id: 'm1', amount: 1500 },
      })
    );
    ctx.store.append(
      makeEvent({
        id: 'e2',
        agreementId: 'a2',
        eventType: 'milestone_created',
        data: { milestone_id: 'm2', amount: 2500 },
      })
    );
    ctx.store.append(makeEvent({ id: 'e3', agreementId: 'a3', eventType: 'created' }));

    const res = await request(ctx.port, '/stats');
    assert.equal(res.status, 200);
    assert.ok(res.json);
    assert.equal(res.json.totalEvents, 3);
    assert.equal(res.json.totalLockedAmount, 4000);
  } finally {
    await ctx.close();
  }
});

test('GET /metrics returns Prometheus text format with counters', async () => {
  const ctx = await startServer();
  try {
    ctx.store.append(makeEvent({ id: 'e1', agreementId: 'a1' }));

    const res = await request(ctx.port, '/metrics');
    assert.equal(res.status, 200);
    assert.match(res.headers['content-type'] || '', /text\/plain/);

    const body = res.body;
    assert.match(body, /^# HELP /m, 'expected Prometheus HELP lines');
    assert.match(body, /^# TYPE /m, 'expected Prometheus TYPE lines');

    const expectedMetrics = [
      'indexer_poll_latency_seconds',
      'indexer_rpc_errors_total',
      'indexer_events_stored_total',
      'indexer_connected_clients',
    ];
    for (const metric of expectedMetrics) {
      assert.ok(body.includes(metric), `expected /metrics to include ${metric}`);
    }

    assert.match(body, /indexer_events_stored_total\s+1\b/);
  } finally {
    await ctx.close();
  }
});

test('GET /metrics tracks connected SSE clients', async () => {
  const ctx = await startServer();
  try {
    const { req, res } = await openSse(ctx.port, '/stream/events');
    assert.equal(res.statusCode, 200);

    await new Promise((resolve) => setTimeout(resolve, 50));

    const metrics = await request(ctx.port, '/metrics');
    assert.equal(metrics.status, 200);
    assert.match(metrics.body, /indexer_connected_clients\s+1\b/);

    req.destroy();
  } finally {
    await ctx.close();
  }
});

test('GET /stream/events opens an SSE stream and sends events', async () => {
  const ctx = await startServer();
  try {
    const { req, res } = await openSse(ctx.port, '/stream/events');
    assert.equal(res.statusCode, 200);
    assert.match(res.headers['content-type'] || '', /text\/event-stream/);

    const received = [];
    res.setEncoding('utf8');
    res.on('data', (chunk) => received.push(chunk));

    ctx.store.append(makeEvent({ id: 'sse-1', agreementId: 'a1' }));

    await new Promise((resolve) => setTimeout(resolve, 100));

    const payload = received.join('');
    assert.ok(payload.includes('sse-1'), `expected SSE payload to include event id, got: ${payload}`);

    req.destroy();
  } finally {
    await ctx.close();
  }
});

test('GET /stream/stats opens an SSE stream and sends stats', async () => {
  const ctx = await startServer();
  try {
    const { req, res } = await openSse(ctx.port, '/stream/stats');
    assert.equal(res.statusCode, 200);
    assert.match(res.headers['content-type'] || '', /text\/event-stream/);

    const received = [];
    res.setEncoding('utf8');
    res.on('data', (chunk) => received.push(chunk));

    await new Promise((resolve) => setTimeout(resolve, 100));

    const payload = received.join('');
    assert.ok(payload.length > 0, 'expected SSE stats payload');

    req.destroy();
  } finally {
    await ctx.close();
  }
});

test('SSE client limit rejects connections beyond maxClients', async () => {
  const ctx = await startServer({ options: { maxClients: 1, maxClientsPerIp: 10 } });
  try {
    const first = await openSse(ctx.port, '/stream/events');
    assert.equal(first.res.statusCode, 200);

    const second = await openSse(ctx.port, '/stream/events');
    assert.ok(
      second.res.statusCode === 429 || second.res.statusCode === 503,
      `expected 429/503 for exceeded client limit, got ${second.res.statusCode}`
    );

    first.req.destroy();
    second.req.destroy();
  } finally {
    await ctx.close();
  }
});

test('SSE client limit rejects connections beyond maxClientsPerIp', async () => {
  const ctx = await startServer({ options: { maxClients: 10, maxClientsPerIp: 1 } });
  try {
    const first = await openSse(ctx.port, '/stream/events');
    assert.equal(first.res.statusCode, 200);

    const second = await openSse(ctx.port, '/stream/events');
    assert.ok(
      second.res.statusCode === 429 || second.res.statusCode === 503,
      `expected 429/503 for exceeded per-IP client limit, got ${second.res.statusCode}`
    );

    first.req.destroy();
    second.req.destroy();
  } finally {
    await ctx.close();
  }
});