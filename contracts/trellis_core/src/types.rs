use soroban_sdk::{contracttype, Address, BytesN, Map, String, Vec};

// ---------------------------------------------------------------------------
// EscrowStatus — lifecycle state machine for an escrow agreement / milestone
// ---------------------------------------------------------------------------
#[contracttype]
#[non_exhaustive]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EscrowStatus {
    /// Agreement created but no funds deposited yet.
    Pending,
    /// Payer has deposited the agreed token amount into the contract.
    Funded,
    /// Payee has submitted proof of work and is awaiting payer approval.
    WorkSubmitted,
    /// Payer approved the milestone; funds released to payee.
    Completed,
    /// Either party raised a dispute; awaiting resolver arbitration.
    Disputed,
    /// Escrowed funds returned to the payer — real tokens moved. Written by
    /// `resolve_dispute` / `resolve_dispute_split` on a ruling in the payer's
    /// favour, and by `expire_milestone` when a `Funded` milestone passes its
    /// deadline without work being submitted.
    Refunded,
    /// Milestone closed while still `Pending`, before any funds were ever
    /// locked. Written by `cancel_unfunded_milestone`, by the payee-side
    /// `decline_unfunded_milestone`, and by `expire_milestone` on a
    /// never-funded milestone; none of them move tokens.
    /// Kept distinct from [`EscrowStatus::Refunded`] so readers of on-chain
    /// state can tell a never-funded closure apart from a real refund without
    /// replaying the event log.
    Cancelled,
}

// ---------------------------------------------------------------------------
// Milestone — a single deliverable within an Agreement
//
// `Eq`/`PartialEq` are derived so a `Milestone` read back from the contract can
// be compared to an expected value with a single `assert_eq!` instead of a
// hand-written field-by-field loop. Deriving them costs nothing at runtime —
// `#[contracttype]` serialisation is unchanged — and it means a new field added
// here is automatically covered by every existing equality assertion, rather
// than silently left out of one that only happens to pluck the fields it knew
// about when it was written.
// ---------------------------------------------------------------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Milestone {
    /// Token amount (in the smallest denomination) locked for this milestone.
    ///
    /// Must be strictly positive — `init` rejects zero or negative amounts
    /// with [`crate::errors::TrellisError::InvalidMilestone`], since a
    /// zero-value milestone creates a noise transaction with no economic
    /// effect and a negative amount is not a meaningful escrow value.
    pub amount: i128,
    /// Current lifecycle state of this milestone.
    pub status: EscrowStatus,
    /// Optional URI linking to delivery proof (e.g. GitHub PR, Figma file).
    ///
    /// `None` means no proof has been submitted yet. This is the only
    /// representation of "no proof" — an empty `Some("")` is not a sentinel
    /// and callers should not construct one.
    pub proof_uri: Option<String>,
    /// Per-milestone token override.
    ///
    /// `None` means this milestone settles in the agreement-level default
    /// token ([`Agreement::token`] / [`AgreementHeader::token`]). `Some(addr)`
    /// lets a single agreement mix tokens — e.g. one milestone in USDC and
    /// another in XLM — by settling this milestone in `addr` instead.
    ///
    /// Every entrypoint that moves funds for a milestone (`lock_funds`,
    /// `approve_and_release`, `release_partial`, `resolve_dispute`,
    /// `resolve_dispute_split`, `expire_milestone`) resolves the token through
    /// [`Milestone::settlement_token`] rather than reading the agreement-level
    /// default directly, so a milestone's funds are always locked and released
    /// in the same token.
    ///
    /// `init` probes every distinct token used by the agreement (the default
    /// plus each override) for liveness and rejects a dead one with
    /// [`crate::errors::TrellisError::InvalidToken`].
    pub token: Option<Address>,
    /// Ledger timestamp recorded when the payee called `submit_work`.
    ///
    /// `None` until work is submitted. Used by `claim_after_review` to decide
    /// whether the agreement's optional review period has elapsed so the payee
    /// can claim payment when the payer never reviews the work.
    pub submitted_at: Option<u64>,
    // NOTE: a `split: Option<MilestoneSplit>` field was briefly added here to
    // record a partial dispute outcome on the milestone itself. It was removed
    // because `Option<T>` over a `#[contracttype]` struct does not satisfy the
    // `ScVal` conversion the derive macro requires when the SDK's `testutils`
    // feature is on, which broke every build of the test suite.
    //
    // Nothing needed it: `resolve_dispute_split` already publishes both legs in
    // the `milestone_resolved` event (`payer_amount`, `payee_amount`), so an
    // indexer can reconstruct a partial outcome from the event log without
    // reading contract state. Reintroducing the field would mean changing how
    // the split is surfaced, not just adding it back.
}

impl Milestone {
    /// Token this milestone settles in, given the agreement-level default.
    ///
    /// Returns the per-milestone override when set, otherwise `default_token`.
    /// Every fund-moving entrypoint must resolve the token through this helper
    /// so a milestone is always locked and released in the same token.
    pub fn settlement_token(&self, default_token: &Address) -> Address {
        match &self.token {
            Some(token) => token.clone(),
            None => default_token.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// Agreement — top-level escrow record stored on-chain
//
// See the note on [`Milestone`] for why `Eq`/`PartialEq` are derived: it lets a
// whole agreement read back from `get_agreement` be asserted with one
// `assert_eq!`, so no field can be added here without every existing equality
// assertion noticing.
// ---------------------------------------------------------------------------
#[contracttype]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Agreement {
    /// Globally unique identifier for this agreement (32-byte hash).
    pub agreement_id: BytesN<32>,
    /// The party funding the escrow (client / buyer).
    pub payer: Address,
    /// The party delivering work and receiving funds (contractor / seller).
    pub payee: Address,
    /// Default SAC or custom token contract used for payments.
    ///
    /// Applies to every milestone whose [`Milestone::token`] is `None`; a
    /// milestone may override it to settle in a different token.
    pub token: Address,
    /// Ordered list of milestones that make up this agreement.
    ///
    /// Must be non-empty — `init` rejects a `milestones` vector with zero
    /// entries, since such an agreement could never transition through any
    /// state.
    pub milestones: Vec<Milestone>,
    /// Trusted third-party address authorised to resolve disputes.
    ///
    /// Must be distinct from both `payer` and `payee` — `init` rejects a
    /// resolver equal to either party, since that would let one side
    /// unilaterally decide its own disputes.
    pub dispute_resolver: Address,
    /// Sum of every milestone's `amount`, pre-computed once in `init`.
    ///
    /// Lets off-chain readers (indexers, the CLI, the frontend) get the
    /// agreement's total value from a single field instead of iterating
    /// `milestones` on every read. Fixed for the lifetime of the agreement —
    /// there is no entrypoint that adds, removes, or resizes milestones after
    /// `init`, so it never needs recomputation.
    pub total_amount: i128,
    /// Optional review period, in seconds, set at `init`.
    ///
    /// `None` disables the payee-side claim path entirely: `claim_after_review`
    /// rejects the call and behaviour is unchanged from before the feature.
    /// `Some(secs)` lets the payee claim a `WorkSubmitted` milestone once
    /// `secs` have elapsed since `submit_work` without the payer approving.
    pub review_period: Option<u64>,
    /// Cumulative amount already paid out to the payee per milestone via
    /// partial releases, keyed by milestone index.
    ///
    /// Empty at `init`; only `release_partial` inserts entries. A milestone
    /// with no entry has released nothing. The amount still held in escrow
    /// for a milestone is always `milestone.amount - released_amounts[id]`,
    /// and every later payout (`approve_and_release`, `claim_after_review`,
    /// `resolve_dispute`, `resolve_dispute_split`) must respect it.
    pub released_amounts: Map<u32, i128>,
}
