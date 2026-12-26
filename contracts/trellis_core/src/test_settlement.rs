//! #590 (balance-delta check on lock) and #591 (O(1) settlement paths).
//! Also covers multi-token agreements (#457), the payer/payee agreement index
//! (#458) and the admin-gated upgrade entrypoint (#459).

use soroban_sdk::{contract, contractimpl, token, Address, BytesN, Env, Map};

use crate::{
    errors::TrellisError,
    test_utils::{
        agreement_id, milestones_from_amounts, milestones_from_token_amounts, setup_mocked,
    },
    types::EscrowStatus,
};

/// Token that keeps 1% of every transfer, so the receiver is credited less
/// than the amount requested.
#[contract]
struct FeeToken;

#[contractimpl]
impl FeeToken {
    pub fn mint(env: Env, to: Address, amount: i128) {
        let mut b: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&0u32)
            .unwrap_or(Map::new(&env));
        b.set(to.clone(), b.get(to).unwrap_or(0) + amount);
        env.storage().instance().set(&0u32, &b);
    }

    pub fn symbol(_env: Env) -> soroban_sdk::String {
        soroban_sdk::String::from_str(&_env, "FEE")
    }

    pub fn balance(env: Env, id: Address) -> i128 {
        let b: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&0u32)
            .unwrap_or(Map::new(&env));
        b.get(id).unwrap_or(0)
    }

    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        let mut b: Map<Address, i128> = env
            .storage()
            .instance()
            .get(&0u32)
            .unwrap_or(Map::new(&env));
        b.set(from.clone(), b.get(from).unwrap_or(0) - amount);
        b.set(to.clone(), b.get(to).unwrap_or(0) + amount - amount / 100);
        env.storage().instance().set(&0u32, &b);
    }
}

#[test]
fn fee_on_transfer_token_cannot_lock_funds() {
    let (env, payer, payee, resolver, _token, client) = setup_mocked();
    let fee_token = env.register(FeeToken, ());
    FeeTokenClient::new(&env, &fee_token).mint(&payer, &10_000);

    let id = agreement_id(&env, 1);
    client.init(
        &id,
        &payer,
        &payee,
        &fee_token,
        &milestones_from_amounts(&env, &[1_000, 1_000]),
        &resolver,
    );

    assert_eq!(
        client.try_lock_funds(&id, &0),
        Err(Ok(TrellisError::TransferShortfall))
    );
    assert_eq!(
        client.try_batch_lock_funds(&id, &soroban_sdk::vec![&env, 0u32, 1u32]),
        Err(Ok(TrellisError::TransferShortfall))
    );
    assert_eq!(
        client.get_milestone(&id, &0).unwrap().status,
        EscrowStatus::Pending
    );
}

#[test]
fn standard_token_still_locks() {
    let (env, payer, payee, resolver, token_address, client) = setup_mocked();
    let id = agreement_id(&env, 2);
    client.init(
        &id,
        &payer,
        &payee,
        &token_address,
        &milestones_from_amounts(&env, &[1_000, 1_000]),
        &resolver,
    );
    client.lock_funds(&id, &0);
    client.batch_lock_funds(&id, &soroban_sdk::vec![&env, 1u32]);
    assert_eq!(
        client.get_milestone(&id, &1).unwrap().status,
        EscrowStatus::Funded
    );
    assert_eq!(
        token::Client::new(&env, &token_address).balance(&client.address),
        2_000
    );
}

/// #457: an agreement whose milestones settle in two different tokens must
/// lock, submit and release each milestone against its own token.
#[test]
fn multi_token_agreement_settles_each_milestone_in_its_own_token() {
    let (env, payer, payee, resolver, token_a, client) = setup_mocked();
    let token_b = env.register_stellar_asset_contract_v2(payer.clone()).address();
    token::StellarAssetClient::new(&env, &token_b).mint(&payer, &10_000);

    let id = agreement_id(&env, 4);
    client.init(
        &id,
        &payer,
        &payee,
        &token_a,
        &milestones_from_token_amounts(&env, &[(token_a.clone(), 1_000), (token_b.clone(), 2_000)]),
        &resolver,
    );

    client.lock_funds(&id, &0);
    client.lock_funds(&id, &1);
    assert_eq!(
        token::Client::new(&env, &token_a).balance(&client.address),
        1_000
    );
    assert_eq!(
        token::Client::new(&env, &token_b).balance(&client.address),
        2_000
    );

    client.submit_work(&id, &0, &None);
    client.submit_work(&id, &1, &None);
    client.approve_and_release(&id, &0);
    client.approve_and_release(&id, &1);

    assert_eq!(token::Client::new(&env, &token_a).balance(&payee), 1_000);
    assert_eq!(token::Client::new(&env, &token_b).balance(&payee), 2_000);
    assert_eq!(token::Client::new(&env, &token_a).balance(&client.address), 0);
    assert_eq!(token::Client::new(&env, &token_b).balance(&client.address), 0);
    assert_eq!(
        client.get_milestone(&id, &0).unwrap().status,
        EscrowStatus::Released
    );
    assert_eq!(
        client.get_milestone(&id, &1).unwrap().status,
        EscrowStatus::Released
    );
}

/// #896: every money-moving path must honour a milestone's own token. This
/// exercises funding, approval, partial release, dispute, split, expiry and
/// batch funding across two distinct tokens, asserting both token balances of
/// the payer, payee and contract after each step.
#[test]
fn multi_token_agreement_covers_all_money_moving_paths() {
    let (env, payer, payee, resolver, token_a, client) = setup_mocked();
    let token_b = env.register_stellar_asset_contract_v2(payer.clone()).address();
    token::StellarAssetClient::new(&env, &token_b).mint(&payer, &100_000);
    token::StellarAssetClient::new(&env, &token_a).mint(&payer, &100_000);

    let bal_a = token::Client::new(&env, &token_a);
    let bal_b = token::Client::new(&env, &token_b);

    let id = agreement_id(&env, 8);
    client.init(
        &id,
        &payer,
        &payee,
        &token_a,
        &milestones_from_token_amounts(
            &env,
            &[
                (token_a.clone(), 1_000),
                (token_b.clone(), 2_000),
                (token_a.clone(), 3_000),
                (token_b.clone(), 4_000),
                (token_a.clone(), 5_000),
                (token_b.clone(), 6_000),
            ],
        ),
        &resolver,
    );

    // Batch funding across both tokens.
    client.batch_lock_funds(&id, &soroban_sdk::vec![&env, 0u32, 1u32, 2u32, 3u32, 4u32, 5u32]);
    assert_eq!(bal_a.balance(&payer), 100_000 - 9_000);
    assert_eq!(bal_b.balance(&payer), 100_000 - 12_000);
    assert_eq!(bal_a.balance(&client.address), 9_000);
    assert_eq!(bal_b.balance(&client.address), 12_000);
    assert_eq!(bal_a.balance(&payee), 0);
    assert_eq!(bal_b.balance(&payee), 0);

    // Approval + release on milestone 0 (token A).
    client.submit_work(&id, &0, &None);
    client.approve_and_release(&id, &0);
    assert_eq!(bal_a.balance(&payee), 1_000);
    assert_eq!(bal_b.balance(&payee), 0);
    assert_eq!(bal_a.balance(&client.address), 8_000);
    assert_eq!(bal_b.balance(&client.address), 12_000);

    // Partial release on milestone 1 (token B).
    client.submit_work(&id, &1, &None);
    client.partial_release(&id, &1, &500);
    assert_eq!(bal_b.balance(&payee), 500);
    assert_eq!(bal_a.balance(&payee), 1_000);
    assert_eq!(bal_b.balance(&client.address), 11_500);
    assert_eq!(bal_a.balance(&client.address), 8_000);

    // Dispute + split on milestone 2 (token A).
    client.submit_work(&id, &2, &None);
    client.dispute(&id, &2, &payer);
    client.resolve_dispute(&id, &2, &1_000, &2_000);
    assert_eq!(bal_a.balance(&payee), 2_000);
    assert_eq!(bal_a.balance(&payer), 100_000 - 9_000 + 2_000);
    assert_eq!(bal_a.balance(&client.address), 6_000);
    assert_eq!(bal_b.balance(&client.address), 11_500);

    // Expiry on milestone 3 (token B) refunds the payer.
    client.expire_milestone(&id, &3);
    assert_eq!(bal_b.balance(&payer), 100_000 - 12_000 + 4_000);
    assert_eq!(bal_b.balance(&client.address), 7_500);
    assert_eq!(bal_a.balance(&client.address), 6_000);

    // Close remaining milestones 4 (token A) and 5 (token B).
    client.submit_work(&id, &4, &None);
    client.approve_and_release(&id, &4);
    client.submit_work(&id, &5, &None);
    client.approve_and_release(&id, &5);
    assert_eq!(bal_a.balance(&payee), 7_000);
    assert_eq!(bal_b.balance(&payee), 6_500);
    assert_eq!(bal_a.balance(&client.address), 0);
    assert_eq!(bal_b.balance(&client.address), 0);
}

/// #457 regression: a single-token agreement (every milestone inheriting the
/// agreement-level default) must keep working exactly as before.
#[test]
fn single_token_agreement_still_settles() {
    let (env, payer, payee, resolver, token_address, client) = setup_mocked();
    let id = agreement_id(&env, 5);
    client.init(
        &id,
        &payer,
        &payee,
        &token_address,
        &milestones_from_amounts(&env, &[500, 500]),
        &resolver,
    );
    client.lock_funds(&id, &0);
    client.submit_work(&id, &0, &None);
    client.approve_and_release(&id, &0);
    assert_eq!(
        token::Client::new(&env, &token_address).balance(&payee),
        500
    );
    assert_eq!(
        client.get_milestone(&id, &0).unwrap().status,
        EscrowStatus::Released
    );
    assert_eq!(
        client.get_milestone(&id, &1).unwrap().status,
        EscrowStatus::Pending
    );
}

/// #458: the payer/payee index must accumulate across multiple `init` calls
/// and stay empty for unrelated addresses.
#[test]
fn agreement_index_tracks_payer_and_payee_across_inits() {
    let (env, payer, payee, resolver, token_address, client) = setup_mocked();
    let other_payee = Address::generate(&env);
    let stranger = Address::generate(&env);

    let id_a = agreement_id(&env, 6);
    client.init(
        &id_a,
        &payer,
        &payee,
        &token_address,
        &milestones_from_amounts(&env, &[100]),
        &resolver,
    );
    let id_b = agreement_id(&env, 7);
    client.init(
        &id_b,
        &payer,
        &other_payee,
        &token_address,
        &milestones_from_amounts(&env, &[100]),
        &resolver,
    );

    let payer_ids = client.get_agreements_for(&payer);
    assert_eq!(payer_ids.len(), 2);
    assert!(payer_ids.contains(id_a.clone()));
    assert!(payer_ids.contains(id_b.clone()));

    let payee_ids = client.get_agreements_for(&payee);
    assert_eq!(payee_ids.len(), 1);
    assert!(payee_ids.contains(id_a.clone()));

    let other_ids = client.get_agreements_for(&other_payee);
    assert_eq!(other_ids.len(), 1);
    assert!(other_ids.contains(id_b.clone()));

    assert_eq!(client.get_agreements_for(&stranger).len(), 0);
}

/// #459: only the configured admin may upgrade the contract.
#[test]
fn upgrade_requires_admin() {
    let (env, payer, _payee, _resolver, _token_address, client) = setup_mocked();
    let wasm_hash = BytesN::from_array(&env, &[7u8; 32]);

    assert_eq!(
        client.try_upgrade(&payer, &wasm_hash),
        Err(Ok(TrellisError::Unauthorized))
    );
}

/// CPU cost of one settlement call on milestone 0 of an `n`-milestone
/// agreement: `approve_and_release` when `approve`, else `lock_funds` (already
/// O(1) per #401, used as the reference).
fn cost(n: usize, approve: bool) -> u64 {
    let (env, payer, payee, resolver, token_address, client) = setup_mocked();
    let id = agreement_id(&env, 3);
    client.init(
        &id,
        &payer,
        &payee,
        &token_address,
        &milestones_from_amounts(&env, &[10i128; 50][..n]),
        &resolver,
    );
    if approve {
        cl

/* … truncated 943 chars — edit only what you need near the top … */
