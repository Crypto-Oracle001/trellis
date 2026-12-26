use soroban_sdk::{contracttype, Address, BytesN, Env, Map, Vec};

use crate::errors::TrellisError;
use crate::types::{Agreement, AgreementHeader, Milestone};

// ---------------------------------------------------------------------------
// DataKey — typed namespace for every ledger entry written by this contract.
// Using an enum prevents accidental key collisions as the contract grows.
// ---------------------------------------------------------------------------
#[contracttype]
pub enum DataKey {
    /// Persistent storage key for an agreement's *header*: every field of the
    /// agreement except its milestone vector.
    /// The inner BytesN<32> is the globally unique agreement ID.
    Agreement(BytesN<32>),
    /// Persistent storage key for one milestone of an agreement, addressed by
    /// the agreement ID and the milestone's index within it.
    ///
    /// Splitting the milestones out of the header (#401) is what keeps a
    /// single-milestone state transition an O(1) ledger write: `lock_funds`,
    /// `submit_work` and friends rewrite only this entry instead of
    /// re-serialising the whole `Vec<Milestone>` back to storage.
    Milestone(BytesN<32>, u32),
    /// Persistent storage key for one milestone's deadline, addressed by the
    /// agreement ID and the milestone's index within it.
    ///
    /// Deadlines live beside the agreement rather than as a field on
    /// [`crate::types::Milestone`] so the `init` argument layout and the
    /// `get_agreement` / `get_milestone` return types stay unchanged for
    /// existing callers.
    ///
    /// Storing one entry per milestone (#757) keeps `lock_funds`,
    /// `batch_lock_funds` and `expire_milestone` O(1): they read or write only
    /// the deadline they care about instead of deserialising a whole-agreement
    /// `Map<u32, u64>` whose cost grew with milestone count.
    Deadline(BytesN<32>, u32),
    /// Persistent storage key for the ledger timestamp at which a milestone's
    /// dispute was raised, addressed by the agreement ID and the milestone's
    /// index within it.
    ///
    /// Recorded when a milestone enters `Disputed` (#898) so the contract has a
    /// durable record of when the resolver stopped being able to settle it. It
    /// lives beside the milestone rather than on [`crate::types::Milestone`] so
    /// the `get_agreement` / `get_milestone` return types stay unchanged for
    /// existing callers, mirroring [`DataKey::Deadline`].
    DisputeRaisedAt(BytesN<32>, u32),
    /// Persistent storage key for the index of agreement IDs in which the
    /// given address is the *payer*.
    ///
    /// Storing one entry per index keeps `init` O(1): appending an agreement
    /// writes a single new entry instead of rewriting a whole `Vec` whose cost
    /// grew with the number of agreements the payer had created.
    PayerAgreement(Address, u32),
    /// Persistent storage key for the number of agreements in which the given
    /// address is the *payer*. Pairs with [`DataKey::PayerAgreement`] to back
    /// the paged `get_agreements_for` view and `get_agreement_count` (#894).
    PayerAgreementCount(Address),
    /// Persistent storage key for one agreement ID in which the given address
    /// is the *payee*, addressed by the payee and the agreement's index within
    /// that payee's list (#894). Mirrors [`DataKey::PayerAgreement`].
    PayeeAgreement(Address, u32),
    /// Persistent storage key for the number of agreements in which the given
    /// address is the *payee*. Mirrors [`DataKey::PayerAgreementCount`].
    PayeeAgreementCount(Address),
    /// Instance storage key for the contract admin address, set once at
    /// deployment. Gates privileged entrypoints such as the WASM upgrade
    /// (#459). Absent until an admin is configured.
    Admin,
    /// Instance storage key for an admin address proposed via the two-step
    /// transfer flow (#883). Cleared once the proposed admin accepts.
    PendingAdmin,
}

// ---------------------------------------------------------------------------
// TTL (rent) parameters
//
// Every persistent ledger entry on Soroban carries a finite time-to-live.
// When the TTL runs out the entry is archived and, without a restore, the data
// is effectively lost.  The TTL does *not* renew itself on write — the
// contract must explicitly call `extend_ttl`.
// ---------------------------------------------------------------------------

/// Ledgers closed in roughly one day, at Stellar's ~5-second close cadence
/// (86_400 / 5 = 17_280).  Used only to express the constants below in
/// human-readable units.
const DAY_IN_LEDGERS: u32 = 17_280;

/// Target lifetime for an agreement entry: ~30 days from the most recent
/// extension.  Every extension resets the entry's TTL to this value.
///
/// This sits well inside Soroban's maximum persistent entry TTL, so the
/// `extend_ttl` call can never be rejected for overshooting the cap.
pub const LEDGER_BUMP: u32 = DAY_IN_LEDGERS * 30;

/// Only pay for an extension once the remaining TTL drops below ~15 days.
///
/// Above this threshold `extend_ttl` is a no-op, so back-to-back writes in the
/// same period do not repeatedly charge rent.  The 15-day gap between the
/// threshold and [`LEDGER_BUMP`] is the window a keeper service has to call
/// `extend_agreement_ttl` on an otherwise idle agreement before it expires.
///
/// `pub` so `test_storage` can age entries past the threshold and assert that a
/// single-milestone transition only re-extends the one entry it wrote (#401).
pub const LEDGER_THRESHOLD: u32 = DAY_IN_LEDGERS * 15;

/// Maximum number of agreement IDs returned by a single `get_agreements_for`
/// page (#894). Callers requesting more are clamped to this value so a single
/// view call can never be forced to read an unbounded number of entries.
pub const MAX_AGREEMENTS_PAGE: u32 = 50;

// ---------------------------------------------------------------------------
// Storage helpers — the only place in the codebase that touches
// env.storage().persistent().  All other modules go through these functions.
// ---------------------------------------------------------------------------

/// Reset the TTL of the single ledger entry `key` to [`LEDGER_BUMP`] ledgers.
///
/// A no-op while the entry still has more than [`LEDGER_THRESHOLD`] ledgers
/// left, and a no-op if the entry does not exist.
fn bump_ttl(env: &Env, key: &DataKey) {
    // extend_ttl traps on a missing entry, so guard the lookup.
    if !env.storage().persistent().has(key) {
        return;
    }

    env.storage()
        .persistent()
        .extend_ttl(key, LEDGER_THRESHOLD, LEDGER_BUMP);
}

/// Reset the TTL of every entry backing agreement `id` — the header plus each
/// of its `milestone_count` milestone and deadline entries.
///
/// Only [`extend_agreement_ttl`] needs this: an agreement is now several ledger
/// entries, so a keeper renewing an idle agreement has to keep the milestone
/// and deadline entries alive too, not just the header. Every other path bumps
/// only the entry it actually touched.
fn bump_agreement_ttls(env: &Env, id: &BytesN<32>, milestone_count: u32) {
    bump_ttl(env, &DataKey::Agreement(id.clone()));

    for milestone_id in 0..milestone_count {
        bump_ttl(env, &DataKey::Milestone(id.clone(), milestone_id));
        bump_ttl(env, &DataKey::Deadline(id.clone(), milestone_id));
        bump_ttl(env, &DataKey::DisputeRaisedAt(id.clone(), milestone_id));
    }
}

/// Append `id` to the payer's agreement index, writing a single new entry and
/// bumping the per-address count. Cost is O(1) regardless of how many
/// agreements the payer already has (#894).
fn append_payer_agreement(env: &Env, payer: &Address, id: &BytesN<32>) {
    let count_key = DataKey::PayerAgreementCount(payer.clone());
    let count: u32 = env
        .storage()
        .persistent()
        .get(&count_key)
        .unwrap_or(0);

    let entry_key = DataKey::PayerAgreement(payer.clone(), count);
    env.storage().persistent().set(&entry_key, id);
    bump_ttl(env, &entry_key);

    env.storage().persistent().set(&count_key, &(count + 1));
    bump_ttl(env, &count_key);
}

/// Append `id` to the payee's agreement index. Mirrors
/// [`append_payer_agreement`] and is likewise O(1) (#894).
fn append_payee_agreement(env: &Env, payee: &Address, id: &BytesN<32>) {
    let count_key = DataKey::PayeeAgreementCount(payee.clone());
    let count: u32 = env
        .storage()
        .persistent()
        .get(&count_key)
        .unwrap_or(0);

    let entry_key = DataKey::PayeeAgreement(payee.clone(), count);
    env.storage().persistent().set(&entry_key, id);
    bump_ttl(env, &entry_key);

    env.storage().persistent().set(&count_key, &(count + 1));
    bump_ttl(env, &count_key);
}

/// Number of agreements in which `address` is the payer (#894).
pub fn get_payer_agreement_count(env: &Env, address: &Address) -> u32 {
    env.storage()
        .persistent()
        .get(&DataKey::PayerAgreementCount(address.clone()))
        .unwrap_or(0)
}

/// Number of agreements in which `address` is the payee (#894).
pub fn get_payee_agreement_count(env: &Env, address: &Address) -> u32 {
    env.storage()
        .persistent()
        .get(&DataKey::PayeeAgreementCount(address.clone()))
        .unwrap_or(0)
}

/// Return one page of agreement IDs for `address`, covering both the payer and
/// payee indexes (#894).
///
/// `start` is the zero-based offset into the combined list (payer agreements
/// first, then payee agreements) and `limit` is clamped to
/// [`MAX_AGREEMENTS_PAGE`]. Out-of-range pages return an empty vector.
pub fn get_agreements_for(
    env: &Env,
    address: &Address,
    start: u32,
    limit: u32,
) -> Vec<BytesN<32>> {
    let limit = if limit > MAX_AGREEMENTS_PAGE {
        MAX_AGREEMENTS_PAGE
    } else {
        limit
    };

    let mut result = Vec::new(env);
    if limit == 0 {
        return result;
    }

    let payer_count = get_payer_agreement_count(env, address);
    let payee_count = get_payee_agreement_count(env, address);
    let total = payer_count + payee_count;

    if start >= total {
        return result;
    }

    let end = core::cmp::min(start.saturating_add(limit), total);
    let mut index = start;
    while index < end {
        let id = if index < payer_count {
            env.storage()
                .persistent()
                .get(&DataKey::PayerAgreement(address.clone(), index))
        } else {
            env.storage()
                .persistent()
                .get(&DataKey::PayeeAgreement(address.clone(), index - payer_count))
        };

        if let Some(id) = id {
            result.push_back(id);
        }
        index += 1;
    }

    result
}

/// Persist a freshly-initialised [`Agreement`] as one header entry plus one
/// entry per milestone.
///
/// Only `init` calls this. Every later state transition goes through
/// [`write_milestone`], which touches exactly one entry — see the
/// `DataKey::Milestone` docs and issue #401 for why that matters for fees.
///
/// Writing alone does **not** renew an entry's TTL, so each write is followed
/// by a [`bump_ttl`] call. Routing both the header and every milestone through
/// helpers that bump guarantees no state-mutating entrypoint can leave an
/// entry to expire.
///
/// # Errors
/// Returns [`TrellisError::InvalidMilestone`] if the agreement's milestone
/// vector is internally inconsistent — an index it claims to have is missing.
pub fn write_agreement(
    env: &Env,
    id: &BytesN<32>,
    agreement: &Agreement,
) -> Result<(), TrellisError> {
    let header = AgreementHeader {
        agreement_id: agreement.agreement_id.clone(),
        payer: agreement.payer.clone(),
        payee: agreement.payee.clone(),
        token: agreement.token.clone(),
        dispute_resolver: agreement.dispute_resolver.clone(),
        total_amount: agreement.total_amount,
        milestone_count: agreement.milestones.len()
