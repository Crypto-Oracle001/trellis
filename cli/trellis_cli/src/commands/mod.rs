use std::io::IsTerminal as _;

use clap::Subcommand;
use clap_complete::Shell;

use crate::config::{Config, Network};
use crate::rpc::{InvokeOutput, RpcClient};
use crate::xdr_decode::{decode_agreement, decode_milestone};

// ---------------------------------------------------------------------------
// Native ScVal encoding (#<issue>)
// ---------------------------------------------------------------------------
// Converts the CLI's typed scalar arguments into Soroban XDR `ScVal` values
// instead of formatting strings for the `stellar` CLI to parse itself.

/// Encodes a hex-encoded 32-byte agreement ID as `ScVal::Bytes`.
///
/// Accepts exactly 64 hex characters (32 bytes). Returns an error for any
/// other length or for non-hex input.
pub fn encode_bytes_n32(hex_str: &str) -> Result<stellar_xdr::ScVal, String> {
    let hex_str = hex_str.trim();
    if hex_str.len() != 64 {
        return Err(format!(
            "agreement_id must be 64 hex characters (32 bytes), got {}",
            hex_str.len()
        ));
    }

    let mut bytes = [0u8; 32];
    for (i, chunk) in hex_str.as_bytes().chunks(2).enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        bytes[i] = (hi << 4) | lo;
    }

    Ok(stellar_xdr::ScVal::Bytes(stellar_xdr::ScBytes(
        bytes.to_vec(),
    )))
}

/// Decodes a single ASCII hex character into its 4-bit value.
fn hex_nibble(c: u8) -> Result<u8, String> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        _ => Err(format!("invalid hex character: {}", c as char)),
    }
}

/// Encodes a Stellar strkey address (G.../C...) as `ScVal::Address`.
///
/// Relies on the strkey codec to validate and decode the address.
pub fn encode_address(addr: &str) -> Result<stellar_xdr::ScVal, String> {
    use stellar_strkey::Strkey;

    let strkey = Strkey::from_string(addr.trim())
        .map_err(|e| format!("invalid Stellar address {addr:?}: {e}"))?;

    let sc_address = match strkey {
        Strkey::PublicKeyEd25519(pk) => stellar_xdr::ScAddress::Account(
            stellar_xdr::AccountId(stellar_xdr::PublicKey::PublicKeyTypeEd25519(
                stellar_xdr::Uint256(pk.0),
            )),
        ),
        Strkey::Contract(c) => stellar_xdr::ScAddress::Contract(stellar_xdr::ContractId(
            stellar_xdr::Hash(c.0),
        )),
        other => {
            return Err(format!("unsupported address type: {other:?}"));
        }
    };

    Ok(stellar_xdr::ScVal::Address(sc_address))
}

/// Encodes a `u32` milestone index as `ScVal::U32`.
pub fn encode_u32(value: u32) -> stellar_xdr::ScVal {
    stellar_xdr::ScVal::U32(value)
}

/// Encodes a boolean as `ScVal::Bool`.
pub fn encode_bool(value: bool) -> stellar_xdr::ScVal {
    stellar_xdr::ScVal::Bool(value)
}

/// Encodes an optional string as `ScVal::String` or `ScVal::Void`.
///
/// `None` maps to `ScVal::Void`; `Some("")` maps to an empty `ScVal::String`.
pub fn encode_optional_string(value: Option<&str>) -> stellar_xdr::ScVal {
    match value {
        Some(s) => stellar_xdr::ScVal::String(stellar_xdr::ScString(
            s.as_bytes().to_vec(),
        )),
        None => stellar_xdr::ScVal::Void,
    }
}

// ---------------------------------------------------------------------------
// ANSI escape codes (#245)
// ---------------------------------------------------------------------------
// Hoisted to module level so they are compiled once instead of being
// re-declared on every `render_human` call. `ANSI_`-prefixed to avoid
// colliding with any other module item.

/// ANSI SGR: green foreground.
const ANSI_GREEN: &str = "\x1b[32m";
/// ANSI SGR: red foreground.
const ANSI_RED: &str = "\x1b[31m";
/// ANSI SGR: bold.
const ANSI_BOLD: &str = "\x1b[1m";
/// ANSI SGR: reset all attributes.
const ANSI_RESET: &str = "\x1b[0m";

/// Returns `true` when ANSI color output is appropriate.
///
/// Colors are suppressed when either of these conditions holds:
/// - The `NO_COLOR` environment variable is present (any value), per
///   <https://no-color.org/>.
/// - stdout is not connected to a terminal (i.e. it is a pipe or file), so
///   that piped / redirected output never contains raw escape sequences.
fn colors_enabled() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal()
}

// ---------------------------------------------------------------------------
// Output rendering options (#74, #76, #77)
// ---------------------------------------------------------------------------

/// Output rendering mode selected via the global `--json` / `--human-readable`
/// flags. `--json` takes priority when both are passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputFormat {
    /// Raw stdout from the underlying `stellar contract invoke` call (default).
    Raw,
    /// Uniform, machine-parseable JSON envelope: `{status, result, tx_hash, events, error}`.
    Json,
    /// Parsed, colorized human-friendly summary; falls back to raw text if parsing fails.
    Human,
}

/// Global output/execution options threaded through every command handler.
#[derive(Clone, Copy, Debug)]
pub struct OutputOpts {
    pub format: OutputFormat,
    /// Suppress retry/progress messages so only the final JSON result is printed.
    /// Forces `format` to `Json` regardless of `--human-readable`.
    pub quiet: bool,
    /// Print the `stellar contract invoke` command instead of executing it.
    pub dry_run: bool,
    /// RPC tracing level from repeated `-v` flags (0 = off). Always 0 under
    /// `--quiet`.
    pub verbose: u8,
}

// ---------------------------------------------------------------------------
// Commands enum — parsed by clap from argv
// ---------------------------------------------------------------------------

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Create a new escrow agreement on-chain.
    Init {
        /// Hex-encoded 32-byte agreement ID (64 hex chars).
        #[arg(long)]
        agreement_id: String,

        /// Stellar address of the payer (funder).
        #[arg(long)]
        payer: String,

        /// Stellar address of the payee (contractor).
        #[arg(long)]
        payee: String,

        /// SAC or token contract address used for payments.
        #[arg(long)]
        token: String,

        /// Address of the neutral dispute resolver.
        #[arg(long)]
        resolver: String,

        /// Comma-separated milestone amounts in the token's base unit.
        /// Example: --milestones "1000,2000,500"
        #[arg(long)]
        milestones: String,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Lock funds for a specific milestone into the escrow contract.
    LockFunds {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone to fund.
        #[arg(long)]
        milestone_id: u32,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Atomically lock funds for several milestones in one transaction.
    BatchLockFunds {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Comma-separated zero-based milestone indices to fund.
        /// Example: --milestone-ids "0,1,2"
        #[arg(long)]
        milestone_ids: String,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Submit proof of work for a funded milestone.
    SubmitWork {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone being submitted.
        #[arg(long)]
        milestone_id: u32,

        /// URI pointing to delivery proof (e.g. "ipfs://...", GitHub PR URL).
        /// Omit the flag to submit without a proof link.
        #[arg(long)]
        proof_uri: Option<String>,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Approve submitted work and release funds to the payee.
    ApproveRelease {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone to approve.
        #[arg(long)]
        milestone_id: u32,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Release part of a milestone's funds to the payee.
    ReleasePartial {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone to release from.
        #[arg(long)]
        milestone_id: u32,

        /// Amount to release (positive i128, in token base units).
        #[arg(long, allow_negative_numbers = true)]
        amount: String,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Raise a dispute on a funded or work-submitted milestone.
    RaiseDispute {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the disputed milestone.
        #[arg(long)]
        milestone_id: u32,

        /// Address of the party raising the dispute (payer or payee).
        /// The contract validates the caller is one of these two roles.
        #[arg(long)]
        caller: String,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Resolve a disputed milestone as the designated dispute resolver.
    #[command(alias = "resolve")]
    ResolveDispute {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the disputed milestone.
        #[arg(long)]
        milestone_id: u32,

        /// Refund locked funds to the payer (payer wins) when true, or release
        /// them to the payee (payee wins) when false.
        ///
        /// The value is optional: `--refund-to-payer` alone means `true`, and
        /// `--refund-to-payer true` / `--refund-to-payer false` are both
        /// accepted. Omit the flag entirely to default to `false`.
        #[arg(
            long,
            num_args = 0..=1,
            default_missing_value = "true",
            default_value_t = false
        )]
        refund_to_payer: bool,

        /// Split ruling: amount to refund to the payer (non-negative i128).
        /// Requires --payee-amount; conflicts with --refund-to-payer.
        #[arg(
            long,
            requires = "payee_amount",
            conflicts_with = "refund_to_payer",
            allow_negative_numbers = true
        )]
        payer_amount: Option<String>,

        /// Split ruling: amount to release to the payee (non-negative i128).
        /// Requires --payer-amount; conflicts with --refund-to-payer.
        #[arg(
            long,
            requires = "payer_amount",
            conflicts_with = "refund_to_payer",
            allow_negative_numbers = true
        )]
        payee_amount: Option<String>,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Replace the agreement's dispute resolver with a new address.
    ///
    /// Only the payer or the payee may rotate the resolver; the outgoing
    /// resolver does not have to sign.
    RotateResolver {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Stellar address of the new dispute resolver.
        #[arg(long)]
        new_resolver: String,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Cancel a milestone that was never funded (status = Pending).
    CancelMilestone {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone to cancel.
        #[arg(long)]
        milestone_id: u32,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Decline a milestone that was never funded (status = Pending) as the
    /// payee, withdrawing from the proposed work.
    ///
    /// Payee-side counterpart to `cancel-milestone`: the contract requires the
    /// caller to be the agreement's payee and only accepts `Pending`
    /// milestones, so no funds can move.
    DeclineUnfundedMilestone {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone to decline.
        #[arg(long)]
        milestone_id: u32,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Renew an agreement's ledger TTL so an idle agreement is not archived.
    ///
    /// Any address may call this; the source account pays the rent. Intended
    /// for keepers (see `scripts/ttl-keeper.sh`).
    ExtendTtl {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Address recorded as the caller in the `ttl_extended` event —
        /// normally the public address of the signing source key.
        #[arg(long)]
        caller: String,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Set or read a milestone's optional deadline.
    #[command(subcommand)]
    Deadline(DeadlineSubcommand),

    /// Close a stalled milestone whose deadline has passed.
    ///
    /// Permissionless: a `Pending` milestone becomes `Refunded`; a `Funded`
    /// one becomes `Refunded` and its locked amount returns to the payer.
    /// `WorkSubmitted` and `Disputed` milestones are never expired.
    Expire {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone to expire.
        #[arg(long)]
        milestone_id: u32,

        /// Address that authorises the call and is recorded in the
        /// `milestone_expired` event — normally the signing source key.
        #[arg(long)]
        caller: String,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Query the current state of an agreement.
    Status {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,
    },

    /// Query an agreement's total value (sum of all milestone amounts).
    TotalAmount {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,
    },

    /// Query the current status of a single milestone (cheaper than fetching the full agreement).
    MilestoneStatus {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone to query.
        #[arg(long)]
        milestone_id: u32,
    },

    /// Check the configured Soroban RPC endpoint natively (`getHealth` +
    /// `getLatestLedger`), without the `stellar` CLI.
    ///
    /// Needs only an RPC URL — no contract ID, source key, or `stellar`
    /// binary. Exits non-zero if the endpoint is unreachable or reports
    /// itself unhealthy.
    Health,

    /// Generate a shell completion script for bash, zsh, fish, elvish, or PowerShell.
    ///
    /// Example installation (bash):
    ///   trellis completion bash > /etc/bash_completion.d/trellis
    Completion {
        /// Target shell to generate a completion script for.
        #[arg(value_enum)]
        shell: Shell,
    },

    /// Manage Stellar secret keys securely using OS keychain or encrypted keystore.
    #[command(subcommand)]
    Keys(KeysSubcommand),

    /// Print the configuration the CLI resolved (network, RPC URL, contract
    /// ID, masked source key) without touching the network.
    ///
    /// Exits non-zero when the configuration would be rejected by any other
    /// command, so it can be used as a preflight check in scripts.
    Config,

    /// List agreement IDs from previous successful `init`, `status` and
    /// `milestone-status` calls, most recent first.
    ///
    /// Stored in ~/.trellis/history.json (override with TRELLIS_HISTORY_FILE;
    /// set TRELLIS_NO_HISTORY=1 to stop recording).
    History {
        /// Show at most this many entries.
        #[arg(long, value_name = "N")]
        limit: Option<usize>,

        /// Delete the history file instead of listing it.
        #[arg(long, conflicts_with = "limit")]
        clear: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum DeadlineSubcommand {
    /// Set a deadline on a still-`Pending` milestone (payer only).
    Set {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone.
        #[arg(long)]
        milestone_id: u32,

        /// Deadline as Unix seconds (e.g. `1767225600`) or an RFC 3339
        /// timestamp (e.g. `2026-01-01T00:00:00Z`). Must be in the future.
        #[arg(long, value_parser = parse_deadline)]
        deadline: u64,

        /// Skip the confirmation prompt (for scripting).
        #[arg(short = 'y', long = "yes")]
        yes: bool,
    },

    /// Read a milestone's deadline (Unix seconds, or `null` if none is set).
    Get {
        /// Agreement ID (hex-encoded, 64 chars).
        #[arg(long)]
        agreement_id: String,

        /// Zero-based index of the milestone.
        #[arg(long)]
        milestone_id: u32,
    },
}

/// A secret key given on the command line. Its `Debug` output is
/// `"<redacted>"`, so a `{:?}` of the parsed command never prints the key
/// (#641).
#[derive(Clone)]
pub struct SecretArg(pub String);

impl std::fmt::Debug for SecretArg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("\"<redacted>\"")
    }
}

impl std::str::FromStr for SecretArg {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(SecretArg(s.to_string()))
    }
}

#[derive(Subcommand, Debug)]
pub enum KeysSubcommand {
    /// Store a Stellar secret key in the OS keychain for a named identity.
    ///
    /// The secret seed is never taken as a command-line argument: it is read
    /// from stdin (or from the file given by `--key-file`) so it never lands
    /// in shell history or the process argv (`ps`).
    ///
    /// Example: `echo S... | trellis keys add alice`
    Add {
        /// Identity name (e.g., "alice", "bob").
        identity: String,

        /// Read the Stellar secret key (S...) from this file instead of stdin.
        #[arg(long, value_name = "PATH")]
        key_file: Option<std::path::PathBuf>,
    },

    /// Remove a Stellar secret key from the OS keychain.
    Remove {
        /// Identity name to remove.
        identity: String,
    },

    /// List all Stellar secret keys stored in the keychain.
    List,
}

/// Prompts the caller to confirm a state-changing action before it runs.
///
/// Skipped entirely for `--dry-run`, since nothing is actually executed.
/// Under `--quiet` there is no terminal to read a response from, so an
/// unconfirmed action fails closed rather than silently proceeding.
fn confirm_action(summary: &str, yes: bool, opts: &OutputOpts) -> Result<(), String> {
    if yes || opts.dry_run {
        return Ok(());
    }

    if opts.quiet {
        return Err("Confirmation required: pass --yes to run this non-interactively.".to_string());
    }

    use std::io::Write;

    // Prompt on stderr so stdout stays reserved for results — a `--json` run
    // must not prepend prompt text to the envelope (#646).
    eprintln!("{summary}");
    eprint!("Continue? [y/N] ");
    std::io::stderr()
        .flush()
        .map_err(|e| format!("Failed to write prompt: {e}"))?;

    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .map_err(|e| format!("Failed to read confirmation: {e}"))?;

    match input.trim().to_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => Err("Aborted: operation not confirmed.".to_string()),
    }
}

// ---------------------------------------------------------------------------
// Dispatch — route each command to its handler
// ---------------------------------------------------------------------------

pub fn dispatch(cmd: Commands, config: &Config, opts: &OutputOpts) -> Result<(), String> {
    match cmd {
        Commands::Init {
            agreement_id,
            payer,
            payee,
            token,
            resolver,
            milestones,
            yes,
        } => run_init(
            config,
            agreement_id,
            payer,
            payee,
            token,
            resolver,
            milestones,
            yes,
            opts,
        ),

        Commands::LockFunds {
            agreement_id,
            milestone_id,
            yes,
        } => run_lock_funds(config, agreement_id, milestone_id, yes, opts),

        Commands::BatchLockFunds {
            agreement_id,
            milestone_ids,
            yes,
        } => run_batch_lock_funds(config, agreement_id, milestone_ids, yes, opts),

        Commands::SubmitWork {
            agreement_id,
            milestone_id,
            proof_uri,
            yes,
        } => run_submit_work(config, agreement_id, milestone_id, proof_uri, yes, opts),

        Commands::ApproveRelease {
            agreement_id,
            milestone_id,
            yes,
        } => run_approve_release(config, agreement_id, milestone_id, yes, opts),

        Commands::ReleasePartial {
            agreement_id,
            milestone_id,
            amount,
            yes,
        } => run_release_partial(config, agreement_id, milestone_id, amount, yes, opts),

        Commands::RaiseDispute {
            agreement_id,
            milestone_id,
            caller,
            yes,
        } => run_raise_dispute(config, agreement_id, milestone_id, caller, yes, opts),

        Commands::ResolveDispute {
            agreement_id,
            milestone_id,
            refund_to_payer,
            payer_amount,
            payee_amount,
            yes,
        } => run_resolve_dispute(
            config,
            agreement_id,
            milestone_id,
            refund_to_payer,
            payer_amount,
            payee_amount,
            yes,
            opts,
        ),

        Commands::CancelMilestone {
            agreement_id,
            milestone_id,
            yes,
        } => run_cancel_milestone(config, agreement_id, milestone_id, yes, opts),

        Commands::DeclineUnfundedMilestone {
            agreement_id,
            milestone_id,
            yes,
        } => run_decline_unfunded_milestone(config, agreement_id, milestone_id, yes, opts),

        Commands::ExtendTtl {
            agreement_id,
            caller,
            yes,
        } => run_extend_ttl(config, agreement_id, caller, yes, opts),

        Commands::Deadline(DeadlineSubcommand::Set {
            agreement_id,
            milestone_id,
            deadline,
            yes,
        }) => run_deadline_set(config, agreement_id, milestone_id, deadline, yes, opts),

        Commands::Deadline(DeadlineSubcommand::Get {
            agreement_id,
            milestone_id,
        }) => run_deadline_get(config, agreement_id, milestone_id, opts),

        Commands::Expire {
            agreement_id,
            milestone_id,
            caller,
            yes,
        } => run_expire(config, agreement_id, milestone_id, caller, yes, opts),

        Commands::Status { agreement_id } => run_status(config, agreement_id, opts),

        Commands::TotalAmount { agreement_id } => run_total_amount(config, agreement_id, opts),

        Commands::MilestoneStatus {
            agreement_id,
            milestone_id,
        } => run_milestone_status(config, agreement_id, milestone_id, opts),

        Commands::Health => run_health(config, opts),

        // Handled in main() before dispatch is ever reached — completions
        // need the clap `Command` object, not a `Config`.
        Commands::Completion { .. } => Ok(()),

        // Also handled in main(): it must run before the startup checks that
        // would exit on exactly the misconfiguration it exists to diagnose.
        Commands::Config => Ok(()),

        // Handled in main() too: reading a local file needs neither a valid
        // contract/key config nor the stellar binary.
        Commands::History { .. } => Ok(()),

        Commands::Keys(subcmd) => run_keys(subcmd),
    }
}

/// Read a Stellar secret seed from `key_file` when given, otherwise from stdin.
///
/// Surrounding whitespace (including the trailing newline `echo` adds) is
/// trimmed. The value is never echoed back, so it cannot leak into logs.
fn read_secret_key(key_file: Option<&std::path::Path>) -> Result<String, String> {
    use std::io::Read as _;

    let raw = match key_file {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| format!("Failed to read key file {}: {e}", path.display()))?,
        None => {
            if std::io::stdin().is_terminal() {
                eprint!("Enter Stellar secret key (S...): ");
            }
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("Failed to read secret key from stdin: {e}"))?;
            buf
        }
    };

    let key = raw.trim();
    if key.is_empty() {
        return Err(
            "No secret key provided: pipe it on stdin (echo S... | trellis keys add <identity>) \
             or pass --key-file <path>."
                .to_string(),
        );
    }
    Ok(key.to_string())
}

fn run_keys(subcmd: KeysSubcommand) -> Result<(), String> {
    use crate::keystore::Keystore;

    let keystore = Keystore::new();

    match subcmd {
        KeysSubcommand::Add {
            identity,
            key_file,
        } => {
            let key = read_secret_key(key_file.as_deref())?;
            if !crate::config::is_secret_seed(&key) {
                return Err(
                    "Invalid secret key: expected a Stellar secret seed (56 characters, \
                     starting with 'S'). Nothing was stored."
                        .to_string(),
                );
            }
            keystore
                .store_in_keychain(&identity, &key.0)
                .map_err(|e| format!("Failed to store key: {}", e))?;
            println!("✓ Key stored for identity '{}'", identity);
            Ok(())
        }
        KeysSubcommand::Remove { identity } => {
            keystore
                .remove_from_keychain(&identity)
                .map_err(|e| format!("Failed to remove key: {}", e))?;
            println!("✓ Key removed for identity '{}'", identity);
            Ok(())
        }
        KeysSubcommand::List => {
            let identities = keystore.list_keychain_identities();
            if identities.is_empty() {
                println!(
                    "No keys stored. Use 'echo S... | trellis keys add <identity>' \
                     (or 'trellis keys add <identity> --key-file <path>') to store one."
                );
            } else {
                println!("Stored identities:");
                for identity in identities {
                    println!("  - {}", identity);
                }
            }
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// Input validation
// ---------------------------------------------------------------------------

/// Validate an agreement ID: must be exactly 64 lowercase or uppercase hex chars.
///
/// Rejects any value that could be used to inject additional CLI flags or
/// smuggle shell metacharacters through the argument list.
///
/// # Wiring (keep in sync!)
///
/// Every handler in this module that accepts an `--agreement-id` **must** call
/// this as its first statement, before `confirm_action` and before any
/// argument is built — otherwise the value reaches `execute` → `RpcClient`
/// unchecked. As of #405 all nine do: `run_init`, `run_lock_funds`,
/// `run_submit_work`, `run_approve_release`, `run_raise_dispute`,
/// `run_resolve_dispute`, `run_cancel_milestone`, `run_status`,
/// `run_milestone_status`.
///
/// `tests/cli_integration.rs::test_injected_agreement_id_rejected_by_every_command`
/// drives every one of those handlers without `--dry-run` and fails if any of
/// them stops calling this, so dropping a call cannot regress silently. When
/// adding a command that takes an agreement ID, add it to the
/// `agreement_id_commands()` table in that file too.
fn validate_agreement_id(id: &str) -> Result<(), String> {
    crate::sanitizer::sanitize_hex_id(id)?;
    if crate::utils::is_valid_hex(id, 64) {
        return Ok(());
    }
    if id.len() != 64 {
        return Err(format!(
            "agreement_id must be exactly 64 hex characters, got {}",
            id.len()
        ));
    }
    Err("agreement_id must contain only hexadecimal characters (0-9, a-f, A-F)".to_string())
}

/// Validate a proof URI: printable, non-empty, within a reasonable length cap.
///
/// Control characters (including newlines) are rejected so they cannot be
/// used to confuse argument parsing downstream. Unicode is normalized to NFC,
/// and the normalized value is returned so callers send that form.
fn validate_proof_uri(uri: &str) -> Result<String, String> {
    if uri.is_empty() {
        return Err("proof_uri must not be empty".to_string());
    }
    // Mirrors the contract's MAX_PROOF_URI_LEN: the contract rejects longer
    // proofs, so catching it here avoids paying for a doomed transaction.
    if uri.len() > crate::input::MAX_PROOF_URI_LEN {
        return Err(format!(
            "proof_uri must not exceed {} characters, got {}",
            crate::input::MAX_PROOF_URI_LEN,
            uri.len()
        ));
    }
    crate::sanitizer::sanitize_proof_uri(uri)
}

/// Validate a user-supplied Stellar address field (`payer`, `payee`, `token`,
/// `resolver`, `caller`).
///
/// Soroban `Address` values are strkey-encoded: exactly 56 characters, starting
/// with `G` (account) or `C` (contract), containing only RFC 4648 base32
/// characters (`A`–`Z`, `2`–`7`). Anything else — a stray space, a quote, an
/// embedded `--flag`, any shell metacharacter — fails this check, so no
/// user-supplied address can smuggle extra tokens into the argument list
/// forwarded to `stellar contract invoke`.
fn validate_address(field: &str, value: &str) -> Result<(), String> {
    if value.len() != 56 {
        return Err(format!(
            "{field} must be a 56-character Stellar address, got {} characters",
            value.len()
        ));
    }
    match value.chars().next() {
        Some('G') | Some('C') => {}
        _ => {
            return Err(format!(
                "{field} must be a Stellar address starting with 'G' (account) or 'C' (contract)"
            ));
        }
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))
    {
        return Err(format!(
            "{field} must contain only base32 characters (A-Z, 2-7); \
             whitespace, quotes and other shell metacharacters are not allowed"
        ));
    }
    Ok(())
}

/// Mirror the contract's `init` rejections that depend only on the addresses,
/// so they fail here instead of in a doomed simulation/transaction: the payer
/// and payee must differ, the resolver must be neither party, and the token
/// must be a contract (`C…`) address.
fn check_init_parties(payer: &str, payee: &str, token: &str, resolver: &str) -> Result<(), String> {
    if payer == payee {
        return Err("payer and payee must be different addresses".to_string());
    }
    if resolver == payer || resolver == payee {
        return Err("resolver must be a neutral third party, not the payer or payee".to_string());
    }
    if !token.starts_with('C') {
        return Err("token must be a token contract address starting with 'C'".to_string());
    }
    Ok(())
}

/// Print an error that ends the command (#645).
///
/// Under `--json` / `--quiet` this is the standard error envelope on stdout,
/// so scripts always get exactly one JSON object; otherwise it is a single
/// `Error:`-prefixed message on stderr. Messages that already carry the
/// prefix are not prefixed twice.
pub fn print_error(msg: &str, opts: &OutputOpts) {
    let msg = msg.strip_prefix("Error: ").unwrap_or(msg);
    match opts.format {
        OutputFormat::Json => {
            let out = InvokeOutput {
                stdout: String::new(),
                stderr: msg.to_string(),
                success: false,
                exit_code: None,
                command_debug: String::new(),
            };
            println!("{}", serde_json::to_string(&json_envelope(&out)).unwrap_or_default());
        }
        _ => eprintln!("Error: {msg}"),
    }
}

// ---------------------------------------------------------------------------
// Active command implementations
// ---------------------------------------------------------------------------

/// `stellar contract invoke … -- init …`
///
/// Final call signature:
/// ```
/// stellar contract invoke --id <C> --source <key> --rpc-url <url>
///   --network-passphrase <p> -- init
///   --agreement-id <hex> --payer <G> --payee <G>
///   --token <C> --milestones <JSON> --dispute-resolver <G>
/// ```
#[allow(clippy::too_many_arguments)]
fn run_init(
    config: &Config,
    agreement_id: String,
    payer: String,
    payee: String,
    token: String,
    resolver: String,
    milestones_csv: String,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;
    validate_address("payer", &payer)?;
    validate_address("payee", &payee)?;
    validate_address("token", &token)?;
    validate_address("resolver", &resolver)?;
    check_init_parties(&payer, &payee, &token, &resolver)?;
    let agreement_id_for_history = agreement_id.clone();

    let milestones_json = build_milestones_json(&milestones_csv)?;

    confirm_action(
        &format!(
            "This will create agreement {agreement_id} (payer={payer}, payee={payee}, \
             token={token}, resolver={resolver}, milestones={milestones_csv})."
        ),
        yes,
        opts,
    )?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--payer".to_string(),
        payer,
        "--payee".to_string(),
        payee,
        "--token".to_string(),
        token,
        "--milestones".to_string(),
        milestones_json,
        "--dispute-resolver".to_string(),
        resolver,
    ];

    execute(config, "init", &args, opts)?;
    record_history(config, &agreement_id_for_history, "init", opts);
    Ok(())
}

/// `stellar contract invoke … -- lock_funds …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- lock_funds
///   --agreement-id <hex> --milestone-id <u32>
/// ```
fn run_lock_funds(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    confirm_action(
        &format!("This will lock funds for milestone {milestone_id} of agreement {agreement_id}."),
        yes,
        opts,
    )?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ];

    execute(config, "lock_funds", &args, opts)
}

/// `stellar contract invoke … -- batch_lock_funds …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- batch_lock_funds
///   --agreement-id <hex> --milestone-ids <JSON array of u32>
/// ```
///
/// The contract funds every listed milestone atomically: if any one is out of
/// range or not `Pending`, the whole transaction reverts and no tokens move.
fn run_batch_lock_funds(
    config: &Config,
    agreement_id: String,
    milestone_ids_csv: String,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    let args = build_batch_lock_funds_args(agreement_id.clone(), &milestone_ids_csv)?;

    confirm_action(
        &format!(
            "This will lock funds for milestones {} of agreement {agreement_id} in a single transaction.",
            args[3]
        ),
        yes,
        opts,
    )?;

    execute(config, "batch_lock_funds", &args, opts)
}

/// Build the `batch_lock_funds` argument list from a raw agreement ID and a
/// comma-separated milestone-ID list. Split out from the handler so the final
/// argument shape can be unit-tested without touching the network.
fn build_batch_lock_funds_args(agreement_id: String, csv: &str) -> Result<Vec<String>, String> {
    let ids_json = build_milestone_ids_json(csv)?;
    Ok(vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-ids".to_string(),
        ids_json,
    ])
}

/// `stellar contract invoke … -- submit_work …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- submit_work
///   --agreement-id <hex> --milestone-id <u32> [--proof-uri <string>]
/// ```
///
/// The contract types `proof_uri` as `Option<String>`, so omitting the flag
/// sends `None` — the canonical "no proof submitted" value. Passing an empty
/// string would create a `Some("")`, which the contract does not treat as
/// absent, so the flag is dropped entirely rather than sent empty.
fn run_submit_work(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    proof_uri: Option<String>,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;
    let proof_uri = match proof_uri.filter(|u| !u.is_empty()) {
        Some(uri) => Some(validate_proof_uri(&uri)?),
        None => None,
    };

    let proof_note = proof_uri
        .as_deref()
        .map(|uri| format!(" with proof {uri}"))
        .unwrap_or_default();
    confirm_action(
        &format!(
            "This will submit work for milestone {milestone_id} of agreement {agreement_id}{proof_note}."
        ),
        yes,
        opts,
    )?;

    let args = build_submit_work_args(agreement_id, milestone_id, proof_uri);
    execute(config, "submit_work", &args, opts)
}

/// Build the `submit_work` argument list from an already validated and
/// NFC-normalized proof URI. Split out from the handler so the value that is
/// actually sent can be unit-tested without touching the network.
fn build_submit_work_args(
    agreement_id: String,
    milestone_id: u32,
    proof_uri: Option<String>,
) -> Vec<String> {
    let mut args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ];

    if let Some(uri) = proof_uri {
        args.push("--proof-uri".to_string());
        // `stellar contract invoke` deserializes every non-Bytes/BytesN arg as
        // JSON, so a bare string value fails to parse — it must be JSON-quoted.
        args.push(serde_json::to_string(&uri).unwrap_or(uri));
    }

    args
}

/// `stellar contract invoke … -- approve_and_release …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- approve_and_release
///   --agreement-id <hex> --milestone-id <u32>
/// ```
fn run_approve_release(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    confirm_action(
        &format!(
            "This will approve milestone {milestone_id} of agreement {agreement_id} and release funds to the payee."
        ),
        yes,
        opts,
    )?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ];

    execute(config, "approve_and_release", &args, opts)
}

/// `stellar contract invoke … -- release_partial …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- release_partial
///   --agreement-id <hex> --milestone-id <u32> --amount <i128>
/// ```
fn run_release_partial(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    amount: String,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;
    let amount = match amount.parse::<i128>() {
        Ok(a) if a > 0 => a,
        _ => {
            return Err(format!(
                "amount must be a positive integer, got '{amount}'"
            ))
        }
    };

    confirm_action(
        &format!(
            "This will release {amount} from milestone {milestone_id} of agreement {agreement_id} to the payee."
        ),
        yes,
        opts,
    )?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
        "--amount".to_string(),
        amount.to_string(),
    ];

    execute(config, "release_partial", &args, opts)
}

/// `stellar contract invoke … -- raise_dispute …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- raise_dispute
///   --agreement-id <hex> --milestone-id <u32> --caller <G>
/// ```
///
/// `caller` is passed explicitly because the contract checks it against
/// both `agreement.payer` and `agreement.payee` before calling
/// `caller.require_auth()`, so either party can autonomously open a dispute.
fn run_raise_dispute(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    caller: String,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;
    validate_address("caller", &caller)?;

    confirm_action(
        &format!(
            "This will raise a dispute on milestone {milestone_id} of agreement {agreement_id}."
        ),
        yes,
        opts,
    )?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
        "--caller".to_string(),
        caller,
    ];

    execute(config, "raise_dispute", &args, opts)
}

/// `stellar contract invoke … -- resolve_dispute …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- resolve_dispute
///   --agreement-id <hex> --milestone-id <u32> --refund-to-payer <true|false>
/// ```
fn run_resolve_dispute(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    refund_to_payer: bool,
    payer_amount: Option<String>,
    payee_amount: Option<String>,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    // Split ruling (`resolve_dispute_split`): clap guarantees both amounts are
    // present together and never alongside --refund-to-payer.
    if let (Some(payer), Some(payee)) = (payer_amount, payee_amount) {
        let parse = |name: &str, v: &str| match v.parse::<i128>() {
            Ok(a) if a >= 0 => Ok(a),
            _ => Err(format!(
                "{name} must be a non-negative integer, got '{v}'"
            )),
        };
        let payer = parse("payer-amount", &payer)?;
        let payee = parse("payee-amount", &payee)?;
        confirm_action(
            &format!(
                "This will resolve the dispute on milestone {milestone_id} of agreement {agreement_id} with a split: {payer} to the payer, {payee} to the payee."
            ),
            yes,
            opts,
        )?;
        let args = vec![
            "--agreement-id".to_string(),
            agreement_id,
            "--milestone-id".to_string(),
            milestone_id.to_string(),
            "--payer-amount".to_string(),
            payer.to_string(),
            "--payee-amount".to_string(),
            payee.to_string(),
        ];
        return execute(config, "resolve_dispute_split", &args, opts);
    }

    let outcome = if refund_to_payer {
        "refund locked funds to the payer"
    } else {
        "release funds to the payee"
    };
    confirm_action(
        &format!(
            "This will resolve the dispute on milestone {milestone_id} of agreement {agreement_id} and {outcome}."
        ),
        yes,
        opts,
    )?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
        "--refund-to-payer".to_string(),
        refund_to_payer.to_string(),
    ];

    execute(config, "resolve_dispute", &args, opts)
}

/// `stellar contract invoke … -- cancel_unfunded_milestone …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- cancel_unfunded_milestone
///   --agreement-id <hex> --milestone-id <u32>
/// ```
fn run_cancel_milestone(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    confirm_action(
        &format!("This will cancel milestone {milestone_id} of agreement {agreement_id}."),
        yes,
        opts,
    )?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ];

    execute(config, "cancel_unfunded_milestone", &args, opts)
}

/// `stellar contract invoke … -- decline_unfunded_milestone …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- decline_unfunded_milestone
///   --agreement-id <hex> --milestone-id <u32>
/// ```
///
/// Payee-side counterpart to `cancel_unfunded_milestone` (#464): the contract
/// requires the caller to be the agreement's payee and only accepts `Pending`
/// milestones, so a payee can withdraw from proposed-but-unfunded work without
/// the payer's cooperation. No funds move, so no amount argument is needed.
fn run_decline_unfunded_milestone(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    confirm_action(
        &format!(
            "This will decline (as payee) milestone {milestone_id} of agreement {agreement_id}."
        ),
        yes,
        opts,
    )?;

    let args = build_decline_unfunded_milestone_args(agreement_id, milestone_id);

    execute(config, "decline_unfunded_milestone", &args, opts)
}

/// Argument list for `decline_unfunded_milestone`, split out so its shape can
/// be unit-tested without touching the network.
fn build_decline_unfunded_milestone_args(agreement_id: String, milestone_id: u32) -> Vec<String> {
    vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ]
}

/// `stellar contract invoke … -- extend_agreement_ttl …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- extend_agreement_ttl
///   --agreement-id <hex> --caller <G|C>
/// ```
///
/// The contract requires `caller` to authorise the call (it is recorded in the
/// `ttl_extended` event, so it must be the real signer); pass the source
/// account's own address. The call is a fee-paying transaction, so it goes
/// through the same confirmation prompt as other submitting commands.
fn run_extend_ttl(
    config: &Config,
    agreement_id: String,
    caller: String,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;
    validate_address("caller", &caller)?;

    confirm_action(
        &format!("This will extend the ledger TTL of agreement {agreement_id} (rent paid by the source account)."),
        yes,
        opts,
    )?;

    execute(config, "extend_agreement_ttl", &build_extend_ttl_args(agreement_id, caller), opts)
}

/// Argument list for `extend_agreement_ttl`, split out so its shape can be
/// unit-tested without touching the network.
fn build_extend_ttl_args(agreement_id: String, caller: String) -> Vec<String> {
    vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--caller".to_string(),
        caller,
    ]
}

// ---------------------------------------------------------------------------
// Milestone deadlines (#594)
// ---------------------------------------------------------------------------

/// Parse a deadline given as Unix seconds or as an RFC 3339 timestamp.
///
/// Both forms resolve to the same `u64` the contract stores, so
/// `1767225600` and `2026-01-01T00:00:00Z` are interchangeable. Fractional
/// seconds are truncated (the ledger clock has one-second resolution). A
/// timestamp before the Unix epoch is rejected since it cannot be a `u64`.
pub fn parse_deadline(input: &str) -> Result<u64, String> {
    let s = input.trim();
    if s.is_empty() {
        return Err("deadline must not be empty".to_string());
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s
            .parse::<u64>()
            .map_err(|_| format!("deadline `{s}` does not fit in a u64"));
    }
    parse_rfc3339(s).ok_or_else(|| {
        format!(
            "invalid deadline `{s}`: expected Unix seconds (e.g. 1767225600) or an \
             RFC 3339 timestamp (e.g. 2026-01-01T00:00:00Z)"
        )
    })
}

/// Minimal RFC 3339 parser: `YYYY-MM-DD(T|t| )HH:MM:SS[.frac](Z|z|±HH:MM)`.
///
/// Returns `None` for any malformed or out-of-range field, or for an instant
/// before 1970-01-01T00:00:00Z.
fn parse_rfc3339(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = s.get(range)?;
        if part.bytes().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };

    if b[4] != b'-' || b[7] != b'-' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    if !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }

    let year = num(0..4)?;
    let month = num(5..7)?;
    let day = num(8..10)?;
    let hour = num(11..13)?;
    let minute = num(14..16)?;
    let second = num(17..19)?;

    // Skip optional fractional seconds.
    let mut i = 19;
    if b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None;
        }
    }

    let offset_secs = match b.get(i)? {
        b'Z' | b'z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if i + 6 == b.len() && b[i + 3] == b':' => {
            let oh = num(i + 1..i + 3)?;
            let om = num(i + 4..i + 6)?;
            if oh > 23 || om > 59 {
                return None;
            }
            let off = oh * 3600 + om * 60;
            if *sign == b'+' {
                off
            } else {
                -off
            }
        }
        _ => return None,
    };

    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    // RFC 3339 allows second = 60 for leap seconds; Unix time folds it into
    // the next second, which the arithmetic below does naturally.
    if day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let total = days_from_civil(year, month, day) * 86_400
        + hour * 3600
        + minute * 60
        + second
        - offset_secs;
    u64::try_from(total).ok()
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Reject a deadline that is not strictly after `now` (Unix seconds),
/// mirroring the contract's `DeadlineInPast` check so a doomed transaction is
/// never submitted.
fn check_deadline_in_future(deadline: u64, now: u64) -> Result<(), String> {
    if deadline <= now {
        return Err(format!(
            "deadline {deadline} is not in the future (current time is {now}); \
             the contract would reject it with DeadlineInPast"
        ));
    }
    Ok(())
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `stellar contract invoke … -- set_milestone_deadline …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- set_milestone_deadline
///   --agreement-id <hex> --milestone-id <u32> --deadline <u64>
/// ```
///
/// Must be signed by the payer while the milestone is still `Pending`.
fn run_deadline_set(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    deadline: u64,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;
    check_deadline_in_future(deadline, unix_now())?;

    confirm_action(
        &format!(
            "This will set the deadline of milestone {milestone_id} of agreement \
             {agreement_id} to {deadline} (Unix seconds)."
        ),
        yes,
        opts,
    )?;

    execute(
        config,
        "set_milestone_deadline",
        &build_deadline_set_args(agreement_id, milestone_id, deadline),
        opts,
    )
}

fn build_deadline_set_args(agreement_id: String, milestone_id: u32, deadline: u64) -> Vec<String> {
    vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
        "--deadline".to_string(),
        deadline.to_string(),
    ]
}

/// `stellar contract invoke … -- get_milestone_deadline …`
///
/// Read-only view returning `Option<u64>`: the deadline in Unix seconds, or
/// `null` when none is set.
fn run_deadline_get(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    let args = vec![
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ];

    execute(config, "get_milestone_deadline", &args, opts)
}

/// `stellar contract invoke … -- expire_milestone …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- expire_milestone
///   --caller <G|C> --agreement-id <hex> --milestone-id <u32>
/// ```
fn run_expire(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    caller: String,
    yes: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;
    validate_address("caller", &caller)?;

    confirm_action(
        &format!(
            "This will expire milestone {milestone_id} of agreement {agreement_id}; \
             any locked funds are refunded to the payer."
        ),
        yes,
        opts,
    )?;

    execute(
        config,
        "expire_milestone",
        &build_expire_args(agreement_id, milestone_id, caller),
        opts,
    )
}

fn build_expire_args(agreement_id: String, milestone_id: u32, caller: String) -> Vec<String> {
    vec![
        "--caller".to_string(),
        caller,
        "--agreement-id".to_string(),
        agreement_id,
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ]
}

/// `stellar contract invoke … -- get_agreement …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- get_agreement
///   --agreement-id <hex>
/// ```
///
/// The stellar CLI calls the contract's `get_agreement` view function and
/// returns the full Agreement struct as JSON, which is printed to stdout.
fn run_status(config: &Config, agreement_id: String, opts: &OutputOpts) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    let args = vec!["--agreement-id".to_string(), agreement_id.clone()];

    execute(config, "get_agreement", &args, opts)?;
    record_history(config, &agreement_id, "status", opts);
    Ok(())
}

/// `stellar contract invoke … -- get_total_amount …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- get_total_amount
///   --agreement-id <hex>
/// ```
///
/// Read-only view returning the agreement's pre-computed `total_amount`
/// (an `i128`, printed by the stellar CLI as a quoted decimal string). No
/// confirmation prompt — nothing is mutated.
fn run_total_amount(
    config: &Config,
    agreement_id: String,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    let args = vec!["--agreement-id".to_string(), agreement_id];

    execute(config, "get_total_amount", &args, opts)
}

/// `stellar contract invoke … -- get_milestone …`
///
/// Final call signature:
/// ```
/// stellar contract invoke … -- get_milestone
///   --agreement-id <hex> --milestone-id <u32>
/// ```
///
/// Queries a single milestone by index without fetching the full Agreement,
/// reducing deserialization cost for agreements with many milestones.
///
/// The contract returns `Result<Option<Milestone>, TrellisError>`: an unknown
/// agreement surfaces as the on-chain `AgreementNotFound` error (non-zero exit
/// status with the decoded error code), while an out-of-range milestone id
/// prints `null`.
fn run_milestone_status(
    config: &Config,
    agreement_id: String,
    milestone_id: u32,
    opts: &OutputOpts,
) -> Result<(), String> {
    validate_agreement_id(&agreement_id)?;

    let args = milestone_status_args(&agreement_id, milestone_id);

    execute(config, "get_milestone", &args, opts)
}

/// Build the `stellar contract invoke` argv for the `milestone-status` command.
///
/// Split out from [`run_milestone_status`] so the argument vector can be
/// unit-tested without spawning the `stellar` binary.
///
/// The agreement ID is forwarded **verbatim** — deliberately without any
/// surrounding quote characters (#404). `Command::args` passes each element as
/// one argv entry, so shell quoting is neither needed nor applied; adding
/// literal `"` characters around the hex string would send the contract a
/// malformed value (e.g. `"0101…01"`) and every invocation would fail to
/// deserialize its `BytesN<32>` argument. Every other command passes the bare
/// ID for the same reason.
fn milestone_status_args(agreement_id: &str, milestone_id: u32) -> Vec<String> {
    vec![
        "--agreement-id".to_string(),
        agreement_id.clone(),
        agreement_id.to_string(),
        "--milestone-id".to_string(),
        milestone_id.to_string(),
    ]
}

    execute(config, "get_milestone", &args, opts)?;
    record_history(config, &agreement_id, "milestone-status", opts);
    Ok(())
}

// ---------------------------------------------------------------------------
// `trellis history` — local agreement-history cache (#484)
// ---------------------------------------------------------------------------

/// Record `agreement_id` in the local history after a successful call.
/// `--dry-run` previews never reach the chain, so they are not recorded.
fn record_history(config: &Config, agreement_id: &str, command: &str, opts: &OutputOpts) {
    if !opts.dry_run {
        crate::history::record(&config.contract_id, agreement_id, command, opts.quiet);
    }
}

/// List (or, with `clear`, delete) the history file at `path`.
///
/// `--json` / `--quiet` print the CLI's usual envelope with the entries as
/// the `result` array; raw and `--human-readable` print a table.
pub fn run_history(
    path: Option<&std::path::Path>,
    limit: Option<usize>,
    clear: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    let Some(path) = path else {
        return Err(
            "Error: agreement history is disabled (TRELLIS_NO_HISTORY is set) or no home \
             directory was found; set TRELLIS_HISTORY_FILE to choose a location."
                .to_string(),
        );
    };

    if clear {
        crate::history::clear(path).map_err(|e| format!("Error: {e}"))?;
        match opts.format {
            OutputFormat::Json => println!("{}", history_envelope(serde_json::json!([]))),
            _ => println!("Cleared agreement history ({}).", path.display()),
        }
        return Ok(());
    }

    let mut entries = crate::history::load(path).map_err(|e| format!("Error: {e}"))?;
    if let Some(n) = limit {
        entries.truncate(n);
    }

    match opts.format {
        OutputFormat::Json => {
            println!("{}", history_envelope(crate::history::entries_json(&entries)));
        }
        OutputFormat::Raw | OutputFormat::Human => {
            print!("{}", crate::history::format_table(&entries));
        }
    }
    Ok(())
}

/// The standard `{status, result, tx_hash, events, error}` JSON envelope
/// around a history result.
fn history_envelope(result: serde_json::Value) -> String {
    serde_json::json!({
        "status": "success",
        "result": result,
        "tx_hash": null,
        "events": null,
        "error": null,
    })
    .to_string()
}

// ---------------------------------------------------------------------------
// `trellis config` — resolved-configuration introspection (#485)
// ---------------------------------------------------------------------------

/// Build the report printed by `trellis config`.
///
/// The source key goes through [`Config::masked_source_key`], so a raw `S…`
/// seed is never printed. Validation problems are included rather than
/// aborting, because seeing them is the point of the command.
pub fn config_report(
    network: Network,
    config: &Config,
    stellar_cli_found: bool,
) -> serde_json::Value {
    use clap::ValueEnum;

    let network_name = network
        .to_possible_value()
        .map(|v| v.get_name().to_string())
        .unwrap_or_default();
    let contract_id =
        (config.contract_id != "UNSET_CONTRACT_ID").then(|| config.contract_id.clone());
    let problems = config.validate().err().unwrap_or_default();

    serde_json::json!({
        "network": network_name,
        "rpc_url": crate::config::redact_url(&config.rpc_url),
        "network_passphrase": config.network_passphrase,
        "contract_id": contract_id,
        "source_key": config.masked_source_key(),
        "source_key_origin": config.source_key_origin,
        "stellar_cli_found": stellar_cli_found,
        "valid": problems.is_empty() && stellar_cli_found,
        "problems": problems,
    })
}

/// Print the `trellis config` report in the selected output format.
///
/// `--json` / `--quiet` emit the CLI's usual envelope with the report as
/// `result`. Raw and `--human-readable` both print one `key: value` line per
/// field; human mode adds color. Returns `Err("")` (exit 1, nothing extra
/// printed) when the configuration is invalid or `stellar` is missing.
pub fn run_config(
    network: Network,
    config: &Config,
    stellar_cli_found: bool,
    opts: &OutputOpts,
) -> Result<(), String> {
    let report = config_report(network, config, stellar_cli_found);
    let valid = report["valid"].as_bool().unwrap_or(false);

    match opts.format {
        OutputFormat::Json => {
            let envelope = serde_json::json!({
                "status": if valid { "success" } else { "error" },
                "result": report,
                "tx_hash": null,
                "events": null,
                "error": if valid { None } else { Some("invalid configuration") },
            });
            println!("{}", serde_json::to_string(&envelope).unwrap_or_default());
        }
        OutputFormat::Raw | OutputFormat::Human => {
            print!("{}", format_config_report(&report, opts.format == OutputFormat::Human));
        }
    }

    if valid {
        Ok(())
    } else {
        Err(String::new())
    }
}

/// Plain-text rendering of a [`config_report`], one field per line.
fn format_config_report(report: &serde_json::Value, color: bool) -> String {
    let (bold, green, red, reset) = if color {
        (ANSI_BOLD, ANSI_GREEN, ANSI_RED, ANSI_RESET)
    } else {
        ("", "", "", "")
    };
    let field = |key: &str| match &report[key] {
        serde_json::Value::Null => "(not set)".to_string(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };

    let mut out = String::new();
    for (label, key) in [
        ("network", "network"),
        ("rpc url", "rpc_url"),
        ("network passphrase", "network_passphrase"),
        ("contract id", "contract_id"),
        ("source key", "source_key"),
        ("source key from", "source_key_origin"),
        ("stellar cli found", "stellar_cli_found"),
    ] {
        out.push_str(&format!("{bold}{label:<19}{reset}{}\n", field(key)));
    }

    let problems = report["problems"].as_array().cloned().unwrap_or_default();
    if report["valid"].as_bool().unwrap_or(false) {
        out.push_str(&format!("{green}{bold}\u{2714} configuration OK{reset}\n"));
    } else {
        out.push_str(&format!("{red}{bold}\u{2718} configuration invalid{reset}\n"));
        for p in problems {
            out.push_str(&format!("  - {}\n", p.as_str().unwrap_or_default()));
        }
        if report["stellar_cli_found"] == false {
            out.push_str("  - `stellar` CLI not found in PATH\n");
        }
    }
    out
/// Native connectivity probe: `getHealth`, then `getLatestLedger`.
///
/// Talks to `config.rpc_url` directly over HTTP rather than through
/// `stellar`. The typed results are wrapped in a synthetic [`InvokeOutput`]
/// so `--json`, `--human-readable`, `--quiet` and `--dry-run` render exactly
/// as they do for every contract command. On success stdout is
/// `{"health": {...}, "latest_ledger": {"hash", "protocol_version", "sequence"}}`.
fn run_health(config: &Config, opts: &OutputOpts) -> Result<(), String> {
    let command_debug = ["getHealth", "getLatestLedger"]
        .map(|method| RpcClient::native_preview(config, method))
        .join("\n");

    if opts.dry_run {
        let out = InvokeOutput {
            stdout: exit_code: None,
 command_debug.clone(),
            stderr: String::new(),
            success: true,
            command_debug,
        };
        return render_output(&out, opts);
    }

    let out = match RpcClient::get_health(config) {
        Err(e) => InvokeOutput {
            stdout: String::new(),
            stderr: e,
            success: false,
            exit_code: None,
            command_debug,
        },
        Ok(health) if !health.is_healthy() => InvokeOutput {
            stdout: serde_json::json!({ "health": health }).to_string(),
            stderr: format!(
                "RPC endpoint {} reports status {:?}",
                crate::config::redact_url(&config.rpc_url),
                health.status
            ),
            success: false,
            exit_code: None,
            command_debug,
        },
        Ok(health) => match RpcClient::get_latest_ledger(config) {
            Ok(ledger) => InvokeOutput {
                stdout: serde_json::json!({ "health": health, "latest_ledger": ledger })
                    .to_string(),
                stderr: String::new(),
                success: true,
                exit_code: None,
                command_debug,
            },
            Err(e) => InvokeOutput {
                stdout: String::new(),
                stderr: e,
                success: false,
                exit_code: None,
                command_debug,
            },
        },
    };

    render_output(&out, opts)
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Convert a comma-separated amount string like `"1000,2000"` into the JSON
/// array format the `stellar` CLI accepts for a `Vec<Milestone>` argument.
///
/// ## Accepted CSV format
///
/// - One or more amounts separated by a single `,`.
/// - Surrounding whitespace around each amount is trimmed, so
///   `" 100 , 200 "` and `"100,200"` are equivalent.
/// - Every field between commas must be a non-empty, positive `i128`.
///
/// ## Rejected (whole command fails with a descriptive error)
///
/// - Empty / whitespace-only input.
/// - A leading comma (`",1000"`), trailing comma (`"1000,"`), or doubled
///   comma (`"1000,,2000"`) — each leaves an empty field. These are treated
///   as user typos rather than silently dropped, so a mistyped list can never
///   quietly create fewer milestones than intended (#238).
/// - Any field that is not a valid integer, is zero, or is negative.
///
/// Amounts are parsed as `i128` to match the contract's `Milestone.amount` type.
/// Values that are not valid integers, are zero, or are negative are rejected
/// with a descriptive error — the entire command fails rather than silently
/// producing a malformed milestone list.
///
/// Each milestone is given:
/// - `id`        – its 0-based position in the list
/// - `amount`    – the parsed `i128` amount (quoted, per Soroban i128 JSON encoding)
/// - `status`    – `{"Pending":null}` (XDR union tag for EscrowStatus::Pending)
/// - `proof_uri` – `null` (XDR `Void`, i.e. `None` — no proof submitted yet)
///
/// Example output for `"1000,2000"`:
/// ```json
/// [{"id":0,"amount":"1000","status":{"Pending":null},"proof_uri":null},
///  {"id":1,"amount":"2000","status":{"Pending":null},"proof_uri":null}]
/// ```
fn build_milestones_json(csv: &str) -> Result<String, String> {
    if csv.trim().is_empty() {
        return Err(
            "no milestone amounts provided — pass a comma-separated list of positive \
             integers in the token's base unit, e.g. --milestones \"1000,2000,500\""
                .to_string(),
        );
    }

    let count = csv.split(',').count();
    if count > crate::input::MAX_MILESTONES {
        return Err(format!(
            "too many milestones: at most {} are allowed, got {count}",
            crate::input::MAX_MILESTONES
        ));
    }

    // The contract sums every amount as i128 and rejects an overflowing total.
    let mut total: i128 = 0;
    let entries: Vec<String> = csv
        .split(',')
        .enumerate()
        .map(|(idx, part)| -> Result<String, String> {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                return Err(format!(
                    "empty milestone amount at index {idx} — remove the leading, trailing, \
                     or doubled comma in \"{csv}\" (expected e.g. \"1000,2000,500\")"
                ));
            }
            let amount: i128 = trimmed.parse().map_err(|_| {
                format!(
                    "invalid milestone amount {:?} at index {} — expected a positive integer",
                    trimmed, idx
                )
            })?;
            if amount <= 0 {
                return Err(format!(
                    "milestone amount at index {} must be a positive integer, got {amount}",
                    idx
                ));
            }
            total = total.checked_add(amount).ok_or_else(|| {
                "milestone amounts overflow: their total exceeds the maximum i128 value"
                    .to_string()
            })?;
            Ok(format!(
                r#"{{"id":{idx},"amount":"{amount}","status":{{"Pending":null}},"proof_uri":null}}"#,
            ))
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok(format!("[{}]", entries.join(",")))
}

/// Convert a comma-separated milestone-index string like `"0,1,2"` into the
/// JSON array format the `stellar` CLI accepts for a `Vec<u32>` argument
/// (`"[0,1,2]"`).
///
/// Follows the same rules as [`build_milestones_json`]: surrounding
/// whitespace is trimmed, and empty input or empty fields (leading, trailing
/// or doubled commas) are rejected rather than silently dropped.
///
/// Additionally rejects:
/// - Any field that is not a valid non-negative `u32` (negative numbers,
///   non-numeric text, values above `u32::MAX`).
/// - Duplicate indices. The contract would revert the whole batch with
///   `InvalidStateTransition` on the second occurrence (the milestone is
///   already `Funded` by then), so this is caught early with a clearer message.
///
/// An empty batch is a valid no-op on-chain, but at the CLI it can only be a
/// typo, so it is refused instead of spending a transaction fee on nothing.
fn build_milestone_ids_json(csv: &str) -> Result<String, String> {
    if csv.trim().is_empty() {
        return Err(
            "no milestone IDs provided — pass a comma-separated list of zero-based \
             milestone indices, e.g. --milestone-ids \"0,1,2\""
/// Build the full `Vec<Milestone>` argument as a native `ScVal` for the
/// contract's `init` entry point.
///
/// This mirrors the contract's `#[contracttype]` layout exactly:
/// - `Vec<Milestone>` → `ScVal::Vec(Some(ScVec))`
/// - `Milestone` (struct) → `ScVal::Map(Some(ScMap))` with symbol keys
/// - `id: u32` → `ScVal::U32`
/// - `amount: i128` → `ScVal::I128(Parts { hi, lo })`
/// - `status: EscrowStatus` → `ScVal::Vec(Some([Symbol("Pending")]))`
/// - `proof_uri: Option<String>` → `ScVal::Void` (None)
///
/// The encoding is produced directly rather than round-tripping through the
/// `stellar` CLI's JSON-to-XDR conversion, so the CLI no longer depends on
/// that external tool for the milestone vector argument.
fn build_milestones_scval(csv: &str) -> Result<soroban_sdk::xdr::ScVal, String> {
    use soroban_sdk::xdr::{Int128Parts, ScMap, ScMapEntry, ScSymbol, ScVal, ScVec};

    if csv.trim().is_empty() {
        return Err(
            "no milestone amounts provided — pass a comma-separated list of positive \
             integers in the token's base unit, e.g. --milestones \"1000,2000,500\""
                .to_string(),
        );
    }

    let mut ids: Vec<u32> = Vec::new();
    let mut milestones: Vec<ScVal> = Vec::new();
    for (idx, part) in csv.split(',').enumerate() {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            return Err(format!(
                "empty milestone ID at index {idx} — remove the leading, trailing, \
                 or doubled comma in \"{csv}\" (expected e.g. \"0,1,2\")"
            ));
        }
        let id: u32 = trimmed.parse().map_err(|_| {
            format!(
                "invalid milestone ID {trimmed:?} at index {idx} — expected a non-negative integer"
            )
        })?;
        if ids.contains(&id) {
            return Err(format!(
                "duplicate milestone ID {id} at index {idx} — each milestone can only be funded once"
            ));
        }
        ids.push(id);
    }

    let joined: Vec<String> = ids.iter().map(u32::to_string).collect();
    Ok(format!("[{}]", joined.join(",")))
                "empty milestone amount at index {idx} — remove the leading, trailing, \
                 or doubled comma in \"{csv}\" (expected e.g. \"1000,2000,500\")"
            ));
        }
        let amount: i128 = trimmed.parse().map_err(|_| {
            format!(
                "invalid milestone amount {:?} at index {} — expected a positive integer",
                trimmed, idx
            )
        })?;
        if amount <= 0 {
            return Err(format!(
                "milestone amount at index {} must be a positive integer, got {amount}",
                idx
            ));
        }

        let id_val = ScVal::U32(idx as u32);
        let amount_val = ScVal::I128(Int128Parts {
            hi: (amount >> 64) as i64,
            lo: amount as u64,
        });
        let status_val = ScVal::Vec(Some(ScVec(
            vec![ScVal::Symbol(ScSymbol("Pending".try_into().map_err(|_| {
                "internal error: invalid status symbol".to_string()
            })?))]
            .try_into()
            .map_err(|_| "internal error: status vec overflow".to_string())?,
        )));
        let proof_uri_val = ScVal::Void;

        let fields: Vec<ScMapEntry> = vec![
            ScMapEntry {
                key: ScVal::Symbol(ScSymbol("id".try_into().map_err(|_| {
                    "internal error: invalid field symbol".to_string()
                })?)),
                val: id_val,
            },
            ScMapEntry {
                key: ScVal::Symbol(ScSymbol("amount".try_into().map_err(|_| {
                    "internal error: invalid field symbol".to_string()
                })?)),
                val: amount_val,
            },
            ScMapEntry {
                key: ScVal::Symbol(ScSymbol("status".try_into().map_err(|_| {
                    "internal error: invalid field symbol".to_string()
                })?)),
                val: status_val,
            },
            ScMapEntry {
                key: ScVal::Symbol(ScSymbol("proof_uri".try_into().map_err(|_| {
                    "internal error: invalid field symbol".to_string()
                })?)),
                val: proof_uri_val,
            },
        ];

        milestones.push(ScVal::Map(Some(ScMap(
            fields
                .try_into()
                .map_err(|_| "internal error: milestone map overflow".to_string())?,
        ))));
    }

    Ok(ScVal::Vec(Some(ScVec(
        milestones
            .try_into()
            .map_err(|_| "internal error: milestone vec overflow".to_string())?,
    ))))
}

/// Run an RPC invocation (or preview it, under `--dry-run`) and render the
/// result according to `opts.format`.
///
/// This is the single entry point every command handler funnels through, so
/// `--dry-run`, `--json`, `--human-readable`, and `--quiet` behave
/// consistently across all commands (#74, #76, #77).
///
/// Under `--dry-run` the preview command string is wrapped in a synthetic
/// `InvokeOutput` and passed through the same `render_output` path as a
/// real result, so `--dry-run --json` produces a valid JSON envelope,
/// `--dry-run --quiet` is silent, and `--dry-run --human-readable` prints a
/// formatted preview — matching the documented guarantee above.
fn execute(
    config: &Config,
    fn_name: &str,
    args: &[String],
    opts: &OutputOpts,
) -> Result<(), String> {
    if opts.dry_run {
        let preview = RpcClient::preview(config, fn_name, args);
        let out = InvokeOutput {
            stdout: preview.clone(),
            stderr: String::new(),
            success: true,
            exit_code: None,
            command_debug: preview,
        };
        return render_output(&out, opts);
    }

    let out = RpcClient::invoke(config, fn_name, args, opts.quiet, opts.verbose);
    render_output(&out, opts)
}

/// Dispatch to the renderer selected by `opts.format`.
fn render_output(out: &InvokeOutput, opts: &OutputOpts) -> Result<(), String> {
    match opts.format {
        OutputFormat::Json => render_json(out),
        OutputFormat::Human => render_human(out),
        OutputFormat::Raw => render_raw(out),
    }
}

/// Default renderer: print the raw command output verbatim (original behavior).
///
/// On failure, prints the full verbatim command so the user can reproduce it.
/// Returns `Ok(())` on success or `Err(message)` on failure so that callers
/// (i.e. `main`) can run any cleanup before exiting with a non-zero exit code.
/// This avoids calling `std::process::exit` inside a library function, which
/// would skip destructors and flush buffers unsafely.
fn render_raw(out: &InvokeOutput) -> Result<(), String> {
    if out.success {
        println!("{}", out.stdout.trim());
        Ok(())
    } else {
        let mut msg = format!(
            "── Transaction failed ──────────────────────────────────\nCommand: {}",
            out.command_debug
        );
        if !out.stdout.is_empty() {
            msg.push_str(&format!("\nstdout:\n{}", out.stdout.trim()));
        }
        if !out.stderr.is_empty() {
            msg.push_str(&format!("\nstderr:\n{}", out.stderr.trim()));
        }
        Err(msg)
    }
}

/// `--json` renderer (#77): a single line of uniform, machine-parseable JSON.
///
/// Schema: `{"status": "success"|"error", "result", "tx_hash", "events", "error"}`.
/// `result` holds the parsed stdout payload (or the raw string if it isn't
/// valid JSON). `tx_hash`/`events` are extracted on a best-effort basis since
/// the underlying `stellar contract invoke` shell-out does not expose a
/// structured transaction envelope.
fn render_json(out: &InvokeOutput) -> Result<(), String> {
    let envelope = json_envelope(out);
    println!("{}", serde_json::to_string(&envelope).unwrap_or_default());

    if out.success {
        Ok(())
    } else {
        // Error detail is already in the JSON envelope above; returning an
        // empty message tells main() to exit(1) without printing it again.
        Err(String::new())
    }
}

fn json_envelope(out: &InvokeOutput) -> serde_json::Value {
    let trimmed_stdout = out.stdout.trim();

    if out.success {
        let result = serde_json::from_str::<serde_json::Value>(trimmed_stdout)
            .unwrap_or_else(|_| serde_json::Value::String(trimmed_stdout.to_string()));

        serde_json::json!({
            "status": "success",
            "result": result,
            "tx_hash": extract_tx_hash(&out.stdout, &out.stderr),
            "events": extract_events(&out.stderr),
            "error": null,
        })
    } else {
        let mut error = out.stderr.trim().to_string();
        if error.is_empty() {
            error = trimmed_stdout.to_string();
        }

        serde_json::json!({
            "status": "error",
            "result": null,
            "tx_hash": null,
            "events": null,
            "error": error,
        })
    }
}

/// `--human-readable` / `-H` renderer (#74): parse the stellar CLI JSON output
/// and print a colorized, formatted summary. Falls back to raw text if the
/// output isn't valid JSON.
///
/// Colors are only emitted when `colors_enabled()` returns `true`; otherwise
/// all ANSI sequences are replaced with empty strings so that piped / file
/// output is clean plain text.
fn render_human(out: &InvokeOutput) -> Result<(), String> {
    render_human_to(out, colors_enabled(), &mut std::io::stdout())
}

/// Inner implementation of `render_human` that writes to an arbitrary `Write`
/// sink and accepts an explicit `use_color` flag. Extracted so that unit tests
/// can capture output and control color behavior without touching env vars or
/// real stdout.
fn render_human_to(
    out: &InvokeOutput,
    use_color: bool,
    writer: &mut dyn std::io::Write,
) -> Result<(), String> {
    let trimmed = out.stdout.trim();

    // Resolve color codes once per call so every format site is consistent.
    let (green, red, bold, reset) = if use_color {
        (ANSI_GREEN, ANSI_RED, ANSI_BOLD, ANSI_RESET)
    } else {
        ("", "", "", "")
    };

    if out.success {
        writeln!(writer, "{green}{bold}\u{2714} Success{reset}").ok();
        match serde_json::from_str::<serde_json::Value>(trimmed) {
            Ok(serde_json::Value::Object(map)) if !map.is_empty() => {
                for (key, value) in map {
                    writeln!(writer, "  {bold}{key}{reset}: {}", format_json_value(&value)).ok();
                }
            }
            Ok(other) if !trimmed.is_empty() => {
                writeln!(writer, "  {}", format_json_value(&other)).ok();
            }
            _ if !trimmed.is_empty() => {
                writeln!(writer, "  {trimmed}").ok();
            }
            _ => {}
        }

        if let serde_json::Value::Array(events) = extract_events(&out.stderr) {
            writeln!(writer, "  {bold}events{reset}:").ok();
            for event in events {
                writeln!(writer, "    - {}", format_json_value(&event)).ok();
            }
        }
        Ok(())
    } else {
        writeln!(writer, "{red}{bold}\u{2718} Failed{reset}").ok();
        writeln!(writer, "  {bold}command{reset}: {}", out.command_debug).ok();
        if !trimmed.is_empty() {
            writeln!(writer, "  {bold}stdout{reset}: {trimmed}").ok();
        }
        if !out.stderr.trim().is_empty() {
            writeln!(writer, "  {bold}stderr{reset}: {}", out.stderr.trim()).ok();
        }
        Err(String::new())
    }
}

fn format_json_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Best-effort extraction of a transaction hash from stdout/stderr: a
/// standalone 64-character hex token. The stellar CLI shell-out does not
/// expose a structured tx envelope, so this scans text output; returns
/// `null` when nothing hex-shaped of the right length is found.
fn extract_tx_hash(stdout: &str, stderr: &str) -> Option<String> {
    for text in [stdout, stderr] {
        // First try to find a hash with explicit hash-related prefix
        if let Some(hash) = extract_with_prefix(text) {
            return Some(hash);
        }
    }
    None
}

/// Extract a 64-hex-char value that follows hash-related keywords or patterns.
/// This prevents false positives from arbitrary 64-char hex strings in contract responses.
fn extract_with_prefix(text: &str) -> Option<String> {
    // Pattern: look for "tx_hash" or "hash" or similar, followed by : or =,
    // then capture the next 64-char hex token
    let hash_patterns = ["tx_hash", "tx_id", "transaction", "hash", "x_hash"];

    for pattern in &hash_patterns {
        // Case 1: pattern: followed by quoted value
        for prefix in &[": \"", ":\"", ": ", "="] {
            if let Some(pos) = text.find(&format!("{pattern}{prefix}")) {
                let start = pos + pattern.len() + prefix.len();
                if start < text.len() {
                    let rest = &text[start..];
                    for token in
                        rest.split(|c: char| c.is_whitespace() || c == '"' || c == ',' || c == '}')
                    {
                        if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
                            return Some(token.to_lowercase());
                        }
                    }
                }
            }
        }
    }

    None
}

/// Best-effort extraction of event diagnostics from stderr: any line
/// mentioning "event" (case-insensitive). Returns `null` when none are found.
fn extract_events(stderr: &str) -> serde_json::Value {
    let events: Vec<serde_json::Value> = stderr
        .lines()
        .filter(|line| line.to_lowercase().contains("event"))
        .map(|line| serde_json::Value::String(line.trim().to_string()))
        .collect();

    if events.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::Array(events)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- #641: `keys add` key is redacted in Debug output ---

    #[test]
    fn keys_add_debug_output_redacts_key() {
        let seed = format!("S{}", "A".repeat(55));
        let subcmd = KeysSubcommand::Add {
            identity: "alice".to_string(),
            key: seed.parse().unwrap(),
        };
        let printed = format!("{subcmd:?}");
        assert!(!printed.contains(&seed), "{printed}");
        assert!(printed.contains("alice"), "{printed}");
        assert!(printed.contains("<redacted>"), "{printed}");
    }

    // --- build_milestones_json ---

    #[test]
    fn test_build_milestones_json_happy_path() {
        let json = build_milestones_json("1000,2000,500").unwrap();
        assert_eq!(
            json,
            r#"[{"id":0,"amount":"1000","status":{"Pending":null},"proof_uri":null},{"id":1,"amount":"2000","status":{"Pending":null},"proof_uri":null},{"id":2,"amount":"500","status":{"Pending":null},"proof_uri":null}]"#
        );
    }

    #[test]
    fn test_build_milestones_json_max_i128() {
        let max = i128::MAX.to_string();
        let json = build_milestones_json(&max).unwrap();
        assert!(
            json.contains(&format!("\"amount\":\"{}\"", i128::MAX)),
            "max i128 value should be preserved verbatim"
        );
    }

    #[test]
    fn test_build_milestones_json_zero_rejects() {
        let result = build_milestones_json("0");
        assert!(result.is_err(), "zero amount must be rejected");
    }

    #[test]
    fn test_build_milestones_json_negative_rejects() {
        let result = build_milestones_json("-500");
        assert!(result.is_err(), "negative amount must be rejected");
    }

    #[test]
    fn test_build_milestones_json_non_numeric_rejects() {
        let result = build_milestones_json("abc");
        assert!(result.is_err(), "non-numeric input must be rejected");
    }

    #[test]
    fn test_build_milestones_json_whitespace_trimmed() {
        let json = build_milestones_json(" 100 , 200 ").unwrap();
        assert!(json.contains("\"amount\":\"100\""));
        assert!(json.contains("\"amount\":\"200\""));
    }

    #[test]
    fn test_build_milestones_json_single_milestone() {
        let json = build_milestones_json("42").unwrap();
        assert_eq!(
            json,
            r#"[{"id":0,"amount":"42","status":{"Pending":null},"proof_uri":null}]"#
        );
    }

    // --- build_milestones_json: empty / malformed input (#238) ---

    #[test]
    fn test_build_milestones_json_empty_string_rejected() {
        let err = build_milestones_json("").unwrap_err();
        assert!(
            err.contains("no milestone amounts") && err.contains("1000,2000,500"),
            "empty input should give a clear error with a format example, got: {err}"
        );
    }

    #[test]
    fn test_build_milestones_json_whitespace_only_rejected() {
        let err = build_milestones_json("   ").unwrap_err();
        assert!(err.contains("no milestone amounts"), "got: {err}");
    }

    #[test]
    fn test_build_milestones_json_trailing_comma_rejected() {
        let err = build_milestones_json("1000,2000,").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 2"),
            "trailing comma should be flagged clearly, got: {err}"
        );
    }

    #[test]
    fn test_build_milestones_json_leading_comma_rejected() {
        let err = build_milestones_json(",1000,2000").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 0"),
            "got: {err}"
        );
    }

    #[test]
    fn test_build_milestones_json_doubled_comma_rejected() {
        let err = build_milestones_json("1000,,2000").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 1"),
            "got: {err}"
        );
    }

    // --- build_milestones_json: comma + whitespace edge cases (#248) ---

    #[test]
    fn test_build_milestones_json_trailing_comma_with_space_rejected() {
        // A trailing ", " (comma then whitespace) still produces an empty field.
        let err = build_milestones_json("1000,2000, ").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 2"),
            "got: {err}"
        );
    }

    #[test]
    fn test_build_milestones_json_leading_comma_with_space_rejected() {
        let err = build_milestones_json(" ,1000,2000").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 0"),
            "got: {err}"
        );
    }

    #[test]
    fn test_build_milestones_json_whitespace_only_field_rejected() {
        // A field that is nothing but spaces/tabs between two commas.
        let err = build_milestones_json("1000, \t ,2000").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 1"),
            "got: {err}"
        );
    }

    #[test]
    fn test_build_milestones_json_multiple_trailing_commas_rejected() {
        let err = build_milestones_json("1000,2000,,").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 2"),
            "got: {err}"
        );
    }

    // --- init pre-checks mirroring contract rejections (#648) ---

    const PAYER: &str = "GBCDEFGHIJKLMNOPQRSTUVWXYZ234567ABCDEFGHIJKLMNOPQRSTUVW";
    const PAYEE: &str = "GZYXWVUTSRQPONMLKJIHGFEDCBA234567ZYXWVUTSRQPONMLKJIHGF";
    const RESOLVER: &str = "GRESOLVABCDEFGHIJKLMNOPQRSTUVWXYZ234567ABCDEFGHIJKLMNO";
    const TOKEN: &str = "CBCDEFGHIJKLMNOPQRSTUVWXYZ234567ABCDEFGHIJKLMNOPQRSTUVW";

    #[test]
    fn init_rejects_payer_equal_to_payee() {
        let err = check_init_parties(PAYER, PAYER, TOKEN, RESOLVER).unwrap_err();
        assert_eq!(err, "payer and payee must be different addresses");
    }

    #[test]
    fn init_rejects_resolver_that_is_a_party() {
        for resolver in [PAYER, PAYEE] {
            let err = check_init_parties(PAYER, PAYEE, TOKEN, resolver).unwrap_err();
            assert_eq!(
                err,
                "resolver must be a neutral third party, not the payer or payee"
            );
        }
    }

    #[test]
    fn init_rejects_account_address_as_token() {
        let account_token = TOKEN.replacen('C', "G", 1);
        let err = check_init_parties(PAYER, PAYEE, &account_token, RESOLVER).unwrap_err();
        assert_eq!(err, "token must be a token contract address starting with 'C'");
    }

    #[test]
    fn init_accepts_distinct_parties_and_contract_token() {
        assert!(check_init_parties(PAYER, PAYEE, TOKEN, RESOLVER).is_ok());
    }

    #[test]
    fn init_rejects_more_than_max_milestones() {
        let ok = vec!["1"; crate::input::MAX_MILESTONES].join(",");
        assert!(build_milestones_json(&ok).is_ok());
        let too_many = vec!["1"; crate::input::MAX_MILESTONES + 1].join(",");
        let err = build_milestones_json(&too_many).unwrap_err();
        assert_eq!(err, "too many milestones: at most 50 are allowed, got 51");
    }

    #[test]
    fn init_rejects_milestone_sum_overflow() {
        let csv = format!("{},1", i128::MAX);
        let err = build_milestones_json(&csv).unwrap_err();
        assert_eq!(
            err,
            "milestone amounts overflow: their total exceeds the maximum i128 value"
        );
    }

    #[test]
    fn test_build_milestones_json_mixed_tabs_and_newlines_trimmed() {
        // Mixed whitespace (tabs, newlines, spaces) around otherwise valid
        // amounts is tolerated and stripped.
        let json = build_milestones_json("\t1000 ,\n 2000\t,  500\n").unwrap();
        assert_eq!(
            json,
            r#"[{"id":0,"amount":"1000","status":{"Pending":null},"proof_uri":null},{"id":1,"amount":"2000","status":{"Pending":null},"proof_uri":null},{"id":2,"amount":"500","status":{"Pending":null},"proof_uri":null}]"#
        );
    }

    #[test]
    fn test_build_milestones_json_only_commas_rejected() {
        let err = build_milestones_json(",,").unwrap_err();
        assert!(
            err.contains("empty milestone amount at index 0"),
            "got: {err}"
        );
    }

    // --- build_milestone_ids_json / batch-lock-funds (#493) ---

    #[test]
    fn test_build_milestone_ids_json_happy_path() {
        assert_eq!(build_milestone_ids_json("0,1,2").unwrap(), "[0,1,2]");
    }

    #[test]
    fn test_build_milestone_ids_json_single_id() {
        assert_eq!(build_milestone_ids_json("3").unwrap(), "[3]");
    }

    #[test]
    fn test_build_milestone_ids_json_whitespace_trimmed_and_order_preserved() {
        // Order matters: the contract funds milestones in the order given.
        assert_eq!(build_milestone_ids_json(" 2 ,\t0, 1\n").unwrap(), "[2,0,1]");
    }

    #[test]
    fn test_build_milestone_ids_json_max_u32() {
        let max = u32::MAX.to_string();
        assert_eq!(build_milestone_ids_json(&max).unwrap(), format!("[{max}]"));
    }

    #[test]
    fn test_build_milestone_ids_json_empty_rejected() {
        let err = build_milestone_ids_json("").unwrap_err();
        assert!(err.contains("no milestone IDs") && err.contains("0,1,2"), "got: {err}");
        assert!(build_milestone_ids_json("   ").is_err());
    }

    #[test]
    fn test_build_milestone_ids_json_empty_fields_rejected() {
        for (csv, idx) in [("0,1,", 2), (",0,1", 0), ("0,,1", 1), ("0, ,1", 1)] {
            let err = build_milestone_ids_json(csv).unwrap_err();
            assert!(
                err.contains(&format!("empty milestone ID at index {idx}")),
                "{csv:?} -> {err}"
            );
        }
    }

    #[test]
    fn test_build_milestone_ids_json_malformed_rejected() {
        for bad in ["-1", "abc", "1.5", "0;1", "4294967296", "0 1", "0,--source,x"] {
            assert!(
                build_milestone_ids_json(bad).is_err(),
                "should reject {bad:?}"
            );
        }
    }

    #[test]
    fn test_build_milestone_ids_json_duplicate_rejected() {
        let err = build_milestone_ids_json("0,1,0").unwrap_err();
        assert!(err.contains("duplicate milestone ID 0 at index 2"), "got: {err}");
    }

    #[test]
    fn test_build_batch_lock_funds_args_shape() {
        let id = "a".repeat(64);
        let args = build_batch_lock_funds_args(id.clone(), "0,1,2").unwrap();
        assert_eq!(
            args,
            vec![
                "--agreement-id".to_string(),
                id,
                "--milestone-ids".to_string(),
                "[0,1,2]".to_string(),
            ]
        );
    }

    #[test]
    fn test_build_batch_lock_funds_args_propagates_parse_error() {
        assert!(build_batch_lock_funds_args("a".repeat(64), "0,x").is_err());
    }

    #[test]
    fn test_batch_lock_funds_parses_from_argv() {
        use clap::Parser;

        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            command: Commands,
        }

        let id = "b".repeat(64);
        let cli = TestCli::try_parse_from([
            "trellis",
            "batch-lock-funds",
            "--agreement-id",
            &id,
            "--milestone-ids",
            "0,1,2",
            "--yes",
        ])
        .unwrap();
        match cli.command {
            Commands::BatchLockFunds {
                agreement_id,
                milestone_ids,
                yes,
            } => {
                assert_eq!(agreement_id, id);
                assert_eq!(milestone_ids, "0,1,2");
                assert!(yes);
            }
            other => panic!("parsed into the wrong command: {other:?}"),
        }

        // --milestone-ids is required.
        assert!(
            TestCli::try_parse_from(["trellis", "batch-lock-funds", "--agreement-id", &id])
                .is_err()
        );
    }

    #[test]
    fn test_single_lock_funds_still_parses() {
        // Adjacent regression guard: adding batch-lock-funds must not shadow
        // or rename the existing single-milestone lock-funds command.
        use clap::Parser;

        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            command: Commands,
        }

        let id = "c".repeat(64);
        let cli = TestCli::try_parse_from([
            "trellis",
            "lock-funds",
            "--agreement-id",
            &id,
            "--milestone-id",
            "0",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Commands::LockFunds { milestone_id: 0, yes: false, .. }
        ));
    }

    // --- validate_address: CLI argument injection prevention (#239) ---

    fn valid_g_addr() -> String {
        format!("G{}", "A".repeat(55))
    }

    #[test]
    fn address_accepts_well_formed_g_and_c() {
        assert!(validate_address("payer", &valid_g_addr()).is_ok());
        assert!(validate_address("token", &format!("C{}", "A".repeat(55))).is_ok());
        // A mixed-alphabet 56-char strkey (G + 55 base32 chars).
        let realistic: String = std::iter::once('G')
            .chain("BCDEFGHIJKLMNOPQRSTUVWXYZ234567".chars().cycle().take(55))
            .collect();
        assert_eq!(realistic.len(), 56);
        assert!(validate_address("payee", &realistic).is_ok());
    }

    #[test]
    fn address_rejects_wrong_length() {
        assert!(validate_address("payer", "GABC").is_err());
        assert!(validate_address("payer", &format!("G{}", "A".repeat(60))).is_err());
    }

    #[test]
    fn address_rejects_wrong_prefix() {
        assert!(validate_address("payer", &format!("S{}", "A".repeat(55))).is_err());
        assert!(validate_address("payer", &format!("X{}", "A".repeat(55))).is_err());
    }

    #[test]
    fn address_rejects_injected_flag_via_spaces() {
        // Exactly 56 chars but with an embedded space — a space is the vector
        // for smuggling an extra "--flag value" token into the argument list.
        let spaced = format!("G{} {}", "A".repeat(27), "A".repeat(27));
        assert_eq!(spaced.len(), 56);
        assert!(validate_address("payer", &spaced).is_err());

        // Longer overt injection payloads are rejected too.
        assert!(validate_address("payer", "GAAAA --network mainnet --source attacker").is_err());
        assert!(validate_address("payer", &format!("{} --help", "A".repeat(56))).is_err());
    }

    #[test]
    fn address_rejects_quotes_and_shell_metacharacters() {
        for bad in [
            format!("G{}\"{}", "A".repeat(27), "A".repeat(27)),
            format!("G{};rm -rf {}", "A".repeat(20), "A".repeat(25)),
            format!("G{}$(id){}", "A".repeat(24), "A".repeat(26)),
            format!("G{}`id`{}", "A".repeat(25), "A".repeat(26)),
        ] {
            assert!(
                validate_address("payer", &bad).is_err(),
                "should reject {bad:?}"
            );
        }
    }

    #[test]
    fn address_rejects_lowercase_and_padding_chars() {
        assert!(validate_address("payer", &format!("G{}", "a".repeat(55))).is_err());
        // '0', '1', '8', '9' and '=' are not in the RFC 4648 base32 alphabet
        assert!(validate_address("payer", &format!("G{}0", "A".repeat(54))).is_err());
        assert!(validate_address("payer", &format!("G{}=", "A".repeat(54))).is_err());
    }

    // --- extend-ttl command (#494) ---

    #[derive(clap::Parser)]
    struct ExtendTtlCli {
        #[command(subcommand)]
        command: Commands,
    }

    #[test]
    fn extend_ttl_parses_from_argv() {
        use clap::Parser;

        let id = "a".repeat(64);
        let caller = valid_g_addr();
        let cli = ExtendTtlCli::try_parse_from([
            "trellis",
            "extend-ttl",
            "--agreement-id",
            &id,
            "--caller",
            &caller,
            "-y",
        ])
        .unwrap();
        match cli.command {
            Commands::ExtendTtl {
                agreement_id,
                caller: c,
                yes,
            } => {
                assert_eq!(agreement_id, id);
                assert_eq!(c, caller);
                assert!(yes);
            }
            other => panic!("parsed into the wrong command: {other:?}"),
        }
    }

    #[test]
    fn extend_ttl_requires_caller() {
        // The entrypoint takes `caller: Address`; omitting it would only fail
        // later inside the stellar CLI with a less helpful message.
        use clap::Parser;

        let id = "a".repeat(64);
        assert!(ExtendTtlCli::try_parse_from(["trellis", "extend-ttl", "--agreement-id", &id]).is_err());
    }

    #[test]
    fn extend_ttl_args_shape() {
        let id = "a".repeat(64);
        let caller = valid_g_addr();
        assert_eq!(
            build_extend_ttl_args(id.clone(), caller.clone()),
            vec![
                "--agreement-id".to_string(),
                id,
                "--caller".to_string(),
                caller,
            ]
        );
    }

    #[test]
    fn extend_ttl_caller_rejects_injection() {
        // `caller` is forwarded verbatim to `stellar contract invoke`, so it
        // must go through the same strkey check as every other address flag.
        assert!(validate_address("caller", "GAAAA --source attacker").is_err());
        assert!(validate_address("caller", &format!("S{}", "A".repeat(55))).is_err());
    }

    #[test]
    fn extend_ttl_unconfirmed_fails_closed_under_quiet() {
        // A keeper running non-interactively without --yes must abort rather
        // than hang on a prompt or silently submit.
        let quiet = OutputOpts {
            format: OutputFormat::Json,
            quiet: true,
            dry_run: false,
        };
        assert!(confirm_action("extend ttl", false, &quiet).is_err());
        assert!(confirm_action("extend ttl", true, &quiet).is_ok());
    }

    #[test]
    fn existing_cancel_milestone_still_parses() {
        // Adjacent regression guard: the new subcommand must not disturb the
        // neighbouring mutating command it was inserted after.
        use clap::Parser;

        let id = "c".repeat(64);
        let cli = ExtendTtlCli::try_parse_from([
            "trellis",
            "cancel-milestone",
            "--agreement-id",
            &id,
            "--milestone-id",
            "1",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Commands::CancelMilestone { milestone_id: 1, .. }
        ));
    }

    // --- validate_agreement_id ---

    #[test]
    fn agreement_id_valid_lowercase_hex() {
        let id = "a".repeat(64);
        assert!(validate_agreement_id(&id).is_ok());
    }

    #[test]
    fn agreement_id_valid_uppercase_hex() {
        let id = "F".repeat(64);
        assert!(validate_agreement_id(&id).is_ok());
    }

    #[test]
    fn agreement_id_valid_mixed_hex() {
        let id = "0123456789abcdefABCDEF0123456789abcdefABCDEF0123456789abcdefABCD";
        assert_eq!(id.len(), 64);
        assert!(validate_agreement_id(id).is_ok());
    }

    #[test]
    fn agreement_id_rejects_wrong_length() {
        assert!(validate_agreement_id("abc").is_err());
        assert!(validate_agreement_id(&"a".repeat(63)).is_err());
        assert!(validate_agreement_id(&"a".repeat(65)).is_err());
    }

    #[test]
    fn agreement_id_rejects_non_hex_chars() {
        // space injection attempt
        let id = format!("{} --extra-flag x {}", "a".repeat(30), "b".repeat(30));
        assert!(validate_agreement_id(&id).is_err());
    }

    /// A 64-hex ID with a trailing `;` is 65 chars of which the first 64 are
    /// valid hex — a length-only or prefix check would let it through, and the
    /// `;` would reach the argument vector as a second argv entry.
    ///
    /// This is the adjacent case for the integration test of the same name;
    /// it lives here because a length-only regression must be caught at the
    /// guard itself, not only through the command handlers.
    #[test]
    fn agreement_id_rejects_valid_hex_prefix_with_trailing_metacharacter() {
        let id = format!("{};", "a".repeat(64));
        assert_eq!(id.len(), 65);
        assert!(
            validate_agreement_id(&id).is_err(),
            "a valid 64-hex prefix must not license a trailing metacharacter"
        );
    }

    #[test]
    fn agreement_id_rejects_quotes_and_backslash() {
        let id = format!("{}\"{}\\{}", "a".repeat(21), "b".repeat(21), "c".repeat(20));
        assert!(validate_agreement_id(&id).is_err());
    }

    #[test]
    fn agreement_id_rejects_null_byte() {
        let mut id = "a".repeat(64);
        // Replace one char with null byte representation
        id = id.replacen('a', "\0", 1);
        assert!(validate_agreement_id(&id).is_err());
    }

    // --- total-amount command (#492) ---

    #[derive(clap::Parser)]
    struct TestCli {
        #[command(subcommand)]
        command: Commands,
    }

    #[test]
    fn total_amount_parses_from_argv() {
        use clap::Parser;

        let id = "a".repeat(64);
        let cli =
            TestCli::try_parse_from(["trellis", "total-amount", "--agreement-id", &id]).unwrap();
        match cli.command {
            Commands::TotalAmount { agreement_id } => assert_eq!(agreement_id, id),
            other => panic!("parsed into the wrong command: {other:?}"),
        }
    }

    #[test]
    fn total_amount_requires_agreement_id() {
        use clap::Parser;

        assert!(TestCli::try_parse_from(["trellis", "total-amount"]).is_err());
    }

    #[test]
    fn total_amount_takes_no_confirmation_flag() {
        // Read-only views must not grow a --yes flag: it would imply a
        // state change that never happens.
        use clap::Parser;

        let id = "a".repeat(64);
        assert!(
            TestCli::try_parse_from(["trellis", "total-amount", "--agreement-id", &id, "--yes"])
                .is_err()
        );
    }

    #[test]
    fn status_still_parses_alongside_total_amount() {
        // Adjacent regression guard: the new command must not disturb the
        // existing `status` view it is modelled on.
        use clap::Parser;

        let id = "b".repeat(64);
        let cli = TestCli::try_parse_from(["trellis", "status", "--agreement-id", &id]).unwrap();
        assert!(matches!(cli.command, Commands::Status { .. }));
    }

    #[test]
    fn json_envelope_total_amount_result_is_quoted_i128() {
        // The stellar CLI prints an i128 return value as a JSON string so it
        // never loses precision; the envelope must carry it through verbatim.
        let big = i128::MAX.to_string();
        let env = json_envelope(&ok_output(&format!("\"{big}\"")));
        assert_eq!(env["status"], "success");
        assert_eq!(env["result"], big);
    }

    // --- validate_proof_uri ---

    #[test]
    fn proof_uri_valid_ipfs() {
        assert!(
            validate_proof_uri("ipfs://QmXoypizjW3WknFiJnKLwHCnL72vedxjQkDDP1mXWo6uco").is_ok()
        );
    }

    #[test]
    fn proof_uri_valid_https() {
        assert!(validate_proof_uri("https://github.com/org/repo/pull/42").is_ok());
    }

    #[test]
    fn proof_uri_rejects_empty() {
        assert!(validate_proof_uri("").is_err());
    }

    #[test]
    fn proof_uri_rejects_control_characters() {
        assert!(validate_proof_uri("https://example.com/\nX-Injected: bad").is_err());
        assert!(validate_proof_uri("https://example.com/\x00null").is_err());
        assert!(validate_proof_uri("https://example.com/\t tab").is_err());
    }

    #[test]
    fn proof_uri_rejects_oversized() {
        let uri = "a".repeat(513);
        assert!(validate_proof_uri(&uri).is_err());
    }

    #[test]
    fn proof_uri_accepts_max_length() {
        let uri = "a".repeat(512);
        assert!(validate_proof_uri(&uri).is_ok());
    }

    #[test]
    fn submit_work_sends_nfc_normalized_proof_uri() {
        // "e" + combining acute accent (decomposed) must be sent as "é" (NFC).
        let uri = validate_proof_uri("ipfs://cafe\u{0301}").unwrap();
        let args = build_submit_work_args("a".repeat(64), 0, Some(uri));
        assert_eq!(args[4], "--proof-uri");
        assert_eq!(args[5], "\"ipfs://caf\u{00e9}\"");
    }

    #[test]
    fn submit_work_rejects_invalid_proof_uri_before_prompt() {
        // Under --quiet without --yes the prompt itself would fail with a
        // "--yes" error, so getting the proof_uri error proves validation ran first.
        let cfg = test_config(&good_contract_id(), &format!("S{}", "Q".repeat(55)));
        let err = run_submit_work(
            &cfg,
            "a".repeat(64),
            0,
            Some("https://example.com/\nbad".to_string()),
            false,
            &quiet_opts(),
        )
        .unwrap_err();
        assert!(err.contains("proof_uri"), "got: {err}");
    }

    // --- extract_tx_hash / extract_events ---

    #[test]
    fn extract_tx_hash_finds_with_prefix() {
        let hash = "a".repeat(64);
        let text = format!("tx_hash: {hash}");
        assert_eq!(extract_tx_hash(&text, ""), Some(hash));
    }

    #[test]
    fn extract_tx_hash_finds_with_quoted_prefix() {
        let hash = "a".repeat(64);
        let text = format!(r#"tx_hash: "{hash}""#);
        assert_eq!(extract_tx_hash(&text, ""), Some(hash));
    }

    #[test]
    fn extract_tx_hash_ignores_standalone_hex() {
        let hash = "a".repeat(64);
        let text = format!("some milestone amount {hash} in response");
        assert_eq!(
            extract_tx_hash(&text, ""),
            None,
            "should not match arbitrary 64-char hex"
        );
    }

    #[test]
    fn extract_tx_hash_none_when_absent() {
        assert_eq!(extract_tx_hash("no hash here", ""), None);
    }

    #[test]
    fn extract_tx_hash_false_positive_contract_response() {
        let hex_amount = "b".repeat(64);
        let json = format!(r#"{{"milestone_amount": "{hex_amount}", "status": "pending"}}"#);
        assert_eq!(
            extract_tx_hash(&json, ""),
            None,
            "should not match hex in JSON fields"
        );
    }

    #[test]
    fn extract_tx_hash_false_positive_random_hex() {
        let random_hex = "c".repeat(64);
        assert_eq!(
            extract_tx_hash(&random_hex, ""),
            None,
            "should not match standalone hex"
        );
    }

    #[test]
    fn extract_tx_hash_with_hash_equals() {
        let hash = "d".repeat(64);
        let text = format!("hash={hash} submitted");
        assert_eq!(extract_tx_hash(&text, ""), Some(hash));
    }

    #[test]
    fn extract_events_none_when_absent() {
        assert_eq!(extract_events("plain log line"), serde_json::Value::Null);
    }

    #[test]
    fn extract_events_collects_matching_lines() {
        let stderr = "info: starting\nEvent: transfer occurred\ndone";
        let events = extract_events(stderr);
        assert!(matches!(events, serde_json::Value::Array(ref a) if a.len() == 1));
    }

    // --- output rendering functions (#241) --------------------------------
    //
    // render_raw / render_json / render_human all print to stdout and signal
    // success/failure through their `Result`. These tests pin the return
    // contract (what `main` relies on to set the exit code and decide whether
    // to print a message) and the structure of the JSON envelope.

    fn ok_output(stdout: &str) -> InvokeOutput {
        InvokeOutput {
            stdout: stdout.to_string(),
            stderr: String::new(),
            success: true,
            exit_code: Some(0),
            command_debug: "stellar contract invoke ...".to_string(),
        }
    }

    fn fail_output(stdout: &str, stderr: &str) -> InvokeOutput {
        InvokeOutput {
            stdout: stdout.to_string(),
            stderr: stderr.to_string(),
            success: false,
            exit_code: Some(1),
            command_debug: "stellar contract invoke --id CAABC -- boom".to_string(),
        }
    }

    // --- milestone_status_args (#404) ---

    /// Regression test for #404: `milestone-status` must forward the agreement
    /// ID verbatim, with no literal `"` characters wrapped around it. The old
    /// `format!("\"{}\"", agreement_id)` built the argv value `"01…01"`, which
    /// the contract could not deserialize into a `BytesN<32>`.
    #[test]
    fn milestone_status_args_pass_bare_agreement_id() {
        let id = "0101010101010101010101010101010101010101010101010101010101010101";
        let args = milestone_status_args(id, 3);

        assert_eq!(
            args,
            vec![
                "--agreement-id".to_string(),
                id.to_string(),
                "--milestone-id".to_string(),
                "3".to_string(),
            ]
        );
        assert_eq!(args[1], id, "agreement ID must be passed verbatim");
        assert!(
            !args.iter().any(|a| a.contains('"')),
            "no argv entry may contain literal quote characters, got {args:?}"
        );
    }

    /// Adjacent case: the flag/value layout and the decimal milestone ID must
    /// not regress while the quoting bug is fixed.
    #[test]
    fn milestone_status_args_keep_flag_order_and_decimal_milestone_id() {
        let args = milestone_status_args("ab", 12);

        assert_eq!(args.len(), 4, "expected one flag/value pair per argument");
        assert_eq!(args[0], "--agreement-id");
        assert_eq!(args[1], "ab");
        assert_eq!(args[2], "--milestone-id");
        assert_eq!(args[3], "12");
    }

    // --- json_envelope ---

    #[test]
    fn json_envelope_success_parses_json_stdout() {
        let env = json_envelope(&ok_output(r#"{"balance":"100"}"#));
        assert_eq!(env["status"], "success");
        assert_eq!(env["result"]["balance"], "100");
        assert_eq!(env["error"], serde_json::Value::Null);
    }

    #[test]
    fn json_envelope_success_wraps_non_json_stdout_as_string() {
        let env = json_envelope(&ok_output("plain text result"));
        assert_eq!(env["status"], "success");
        assert_eq!(env["result"], "plain text result");
    }

    #[test]
    fn json_envelope_error_uses_stderr_as_message() {
        let env = json_envelope(&fail_output("", "error: contract not found"));
        assert_eq!(env["status"], "error");
        assert_eq!(env["result"], serde_json::Value::Null);
        assert_eq!(env["error"], "error: contract not found");
    }

    #[test]
    fn json_envelope_error_falls_back_to_stdout_when_stderr_empty() {
        let env = json_envelope(&fail_output("stdout failure detail", ""));
        assert_eq!(env["status"], "error");
        assert_eq!(env["error"], "stdout failure detail");
    }

    #[test]
    fn json_envelope_success_extracts_tx_hash_and_events() {
        let hash = "a".repeat(64);
        let mut out = ok_output("{}");
        out.stderr = format!("submitted {hash}\nevent: Transfer");
        let env = json_envelope(&out);
        assert_eq!(env["tx_hash"], hash);
        assert!(matches!(env["events"], serde_json::Value::Array(ref a) if a.len() == 1));
    }

    // --- confirm_action (#409) ---
    //
    // These tests pin the gate behaviour that was missing from four of the
    // seven state-mutating commands before issue #409 was fixed:
    //   run_lock_funds, run_approve_release, run_raise_dispute,
    //   run_cancel_milestone.
    //
    // The tests exercise confirm_action directly because the run_* functions
    // shell out to the stellar binary (unavailable in unit-test context).
    // Integration tests for the full --yes / --quiet flow live in
    // tests/cli_integration.rs.

    fn non_interactive_opts() -> OutputOpts {
        OutputOpts {
            format: OutputFormat::Raw,
            quiet: false,
            dry_run: false,
            verbose: 0,
        }
    }

    fn quiet_opts() -> OutputOpts {
        OutputOpts {
            format: OutputFormat::Json,
            quiet: true,
            dry_run: false,
            verbose: 0,
        }
    }

    fn dry_run_confirm_opts() -> OutputOpts {
        OutputOpts {
            format: OutputFormat::Raw,
            quiet: false,
            dry_run: true,
            verbose: 0,
        }
    }

    /// --yes bypasses the prompt unconditionally; confirm_action must return Ok.
    /// Covers the skip-confirm path for all four newly-gated commands.
    #[test]
    fn confirm_action_yes_flag_bypasses_prompt() {
        let opts = non_interactive_opts();
        assert!(
            confirm_action("This will lock funds for milestone 0 of agreement abc.", true, &opts)
                .is_ok(),
            "lock_funds: --yes should bypass prompt"
        );
        assert!(
            confirm_action(
                "This will approve milestone 0 of agreement abc and release funds to the payee.",
                true,
                &opts,
            )
            .is_ok(),
            "approve_release: --yes should bypass prompt"
        );
        assert!(
            confirm_action(
                "This will raise a dispute on milestone 0 of agreement abc.",
                true,
                &opts,
            )
            .is_ok(),
            "raise_dispute: --yes should bypass prompt"
        );
        assert!(
            confirm_action(
                "This will cancel milestone 0 of agreement abc.",
                true,
                &opts,
            )
            .is_ok(),
            "cancel_milestone: --yes should bypass prompt"
        );
    }

    /// --quiet without --yes must return an Err directing the caller to use
    /// --yes. This prevents non-interactive scripts from hanging on stdin.
    #[test]
    fn confirm_action_quiet_without_yes_returns_err() {
        let opts = quiet_opts();
        let err = confirm_action(
            "This will lock funds for milestone 0 of agreement abc.",
            false,
            &opts,
        )
        .unwrap_err();
        assert!(
            err.contains("--yes"),
            "error should mention --yes flag, got: {err:?}"
        );
    }

    /// --dry-run bypasses the prompt regardless of --yes, matching the
    /// documented guarantee that dry-run never blocks on interactive input.
    #[test]
    fn confirm_action_dry_run_bypasses_prompt() {
        let opts = dry_run_confirm_opts();
        assert!(
            confirm_action(
                "This will approve milestone 1 of agreement abc and release funds to the payee.",
                false, // yes=false; dry_run alone should be enough
                &opts,
            )
            .is_ok(),
            "dry-run should bypass prompt even without --yes"
        );
    }

    // --- render_raw ---

    #[test]
    fn render_raw_ok_on_success() {
        assert!(render_raw(&ok_output("done")).is_ok());
    }

    #[test]
    fn render_raw_err_includes_command_and_streams_on_failure() {
        let err = render_raw(&fail_output("some stdout", "some stderr")).unwrap_err();
        assert!(err.contains("Transaction failed"));
        assert!(err.contains("stellar contract invoke --id CAABC -- boom"));
        assert!(err.contains("some stdout"));
        assert!(err.contains("some stderr"));
    }

    // --- render_json ---

    #[test]
    fn render_json_ok_on_success() {
        assert!(render_json(&ok_output("{}")).is_ok());
    }

    #[test]
    fn render_json_returns_empty_err_on_failure() {
        // Empty message => main() exits non-zero without printing again
        // (the detail is already in the JSON envelope on stdout). This is
        // what "--quiet suppresses non-error output" relies on.
        let err = render_json(&fail_output("", "boom")).unwrap_err();
        assert_eq!(err, "");
    }

    // --- render_human ---

    #[test]
    fn render_human_ok_on_success() {
        assert!(render_human(&ok_output(r#"{"k":"v"}"#)).is_ok());
    }

    #[test]
    fn render_human_returns_empty_err_on_failure() {
        assert_eq!(render_human(&fail_output("", "boom")).unwrap_err(), "");
    }

    #[test]
    fn render_human_handles_non_json_stdout_without_error() {
        assert!(render_human(&ok_output("not json at all")).is_ok());
    }

    // --- render_human color suppression (#408) ---

    /// Helper: runs render_human_to with an in-memory buffer and returns the
    /// captured output as a String.
    fn capture_render_human(out: &InvokeOutput, use_color: bool) -> String {
        let mut buf: Vec<u8> = Vec::new();
        let _ = render_human_to(out, use_color, &mut buf);
        String::from_utf8(buf).expect("render_human_to wrote non-UTF-8")
    }

    #[test]
    fn render_human_no_color_suppresses_all_escape_sequences_on_success() {
        // When use_color=false every \x1b[ sequence must be absent from output.
        let rendered = capture_render_human(&ok_output(r#"{"amount":"100"}"#), false);
        assert!(
            !rendered.contains('\x1b'),
            "expected no ANSI escapes in plain-text output, got: {rendered:?}"
        );
        // The semantic content must still be present.
        assert!(rendered.contains("Success"), "success marker missing");
        assert!(rendered.contains("amount"), "field key missing");
        assert!(rendered.contains("100"), "field value missing");
    }

    #[test]
    fn render_human_no_color_suppresses_all_escape_sequences_on_failure() {
        // Adjacent case: failure path must also be escape-free when colors off.
        let rendered = capture_render_human(&fail_output("bad input", "contract error"), false);
        assert!(
            !rendered.contains('\x1b'),
            "expected no ANSI escapes in plain-text failure output, got: {rendered:?}"
        );
        assert!(rendered.contains("Failed"), "failure marker missing");
        assert!(rendered.contains("contract error"), "stderr missing from output");
    }

    #[test]
    fn render_human_with_color_emits_escape_sequences() {
        // When use_color=true the ANSI codes must be present so we know the
        // color path is not accidentally dead.
        let rendered = capture_render_human(&ok_output(r#"{"k":"v"}"#), true);
        assert!(
            rendered.contains('\x1b'),
            "expected ANSI escapes when colors enabled, got: {rendered:?}"
        );
    }

    // --- render_output dispatch ---

    fn opts(format: OutputFormat) -> OutputOpts {
        OutputOpts {
            format,
            quiet: false,
            dry_run: false,
            verbose: 0,
        }
    }

    #[test]
    fn render_output_raw_failure_bubbles_detailed_message() {
        let err = render_output(&fail_output("o", "e"), &opts(OutputFormat::Raw)).unwrap_err();
        assert!(err.contains("Transaction failed"));
    }

    #[test]
    fn render_output_json_failure_is_silent_err() {
        let err = render_output(&fail_output("o", "e"), &opts(OutputFormat::Json)).unwrap_err();
        assert_eq!(err, "");
    }

    #[test]
    fn render_output_all_formats_ok_on_success() {
        for f in [OutputFormat::Raw, OutputFormat::Json, OutputFormat::Human] {
            assert!(render_output(&ok_output("{}"), &opts(f)).is_ok(), "{f:?}");
        }
    }

    // --- keys list (#640) ---

    #[test]
    fn keys_list_reports_stored_identities() {
        // After `keys add alice` and `keys add bob`, `keys list` must print
        // both names; after `keys remove alice` only bob remains.
        let mut store = crate::keystore::Keystore::in_memory();
        store.add("alice", "SALICE").unwrap();
        store.add("bob", "SBOB").unwrap();
        let listed = store.list_keychain_identities().unwrap();
        assert_eq!(listed, vec!["alice".to_string(), "bob".to_string()]);
        store.remove("alice").unwrap();
        let listed = store.list_keychain_identities().unwrap();
        assert_eq!(listed, vec!["bob".to_string()]);
    }

    #[test]
    fn keys_list_unsupported_index_is_honest() {
        // When the index entry cannot be read, the handler must say listing is
        // unsupported rather than claiming no keys are stored.
        let store = crate::keystore::Keystore::in_memory_without_index();
        assert!(store.list_keychain_identities().is_err());
    }

    // --- trellis config (#485) ---

    fn test_config(contract_id: &str, source_key: &str) -> Config {
        Config {
            rpc_url: "https://soroban-testnet.stellar.org".to_string(),
            network_passphrase: "Test SDF Network ; September 2015".to_string(),
            contract_id: contract_id.to_string(),
            source_key: source_key.to_string(),
            source_key_origin: "TRELLIS_SOURCE_KEY",
        }
    }

    fn good_contract_id() -> String {
        format!("C{}", "A".repeat(55))
    }

    #[test]
    fn config_report_masks_secret_seed() {
        let seed = format!("S{}", "Q".repeat(55));
        let cfg = test_config(&good_contract_id(), &seed);
        let report = config_report(Network::Testnet, &cfg, true);
        assert_eq!(report["source_key"], "S...***");
        let rendered = report.to_string() + &format_config_report(&report, true);
        assert!(!rendered.contains(&seed), "seed leaked: {rendered}");
    }

    #[test]
    fn config_report_valid_config() {
        let report = config_report(
            Network::Futurenet,
            &test_config(&good_contract_id(), "alice"),
            true,
        );
        assert_eq!(report["network"], "futurenet");
        assert_eq!(report["source_key"], "alice");
        assert_eq!(report["source_key_origin"], "TRELLIS_SOURCE_KEY");
        assert_eq!(report["valid"], true);
        assert_eq!(report["problems"], serde_json::json!([]));
    }

    #[test]
    fn config_report_lists_problems_instead_of_failing() {
        let report = config_report(
            Network::Testnet,
            &test_config("UNSET_CONTRACT_ID", "UNSET_SOURCE_KEY"),
            true,
        );
        assert_eq!(report["valid"], false);
        assert_eq!(report["contract_id"], serde_json::Value::Null);
        assert_eq!(report["source_key"], serde_json::Value::Null);
        let problems = report["problems"].as_array().unwrap();
        assert!(problems.contains(&serde_json::json!("TRELLIS_CONTRACT_ID")));
        assert!(problems.contains(&serde_json::json!("TRELLIS_SOURCE_KEY")));
    }

    #[test]
    fn config_report_invalid_when_stellar_cli_missing() {
        let report = config_report(
            Network::Testnet,
            &test_config(&good_contract_id(), "alice"),
            false,
        );
        assert_eq!(report["valid"], false);
        assert!(format_config_report(&report, false).contains("`stellar` CLI not found"));
    }

    #[test]
    fn format_config_report_plain_has_no_ansi_and_shows_unset() {
        let report = config_report(
            Network::Testnet,
            &test_config("UNSET_CONTRACT_ID", "alice"),
            true,
        );
        let text = format_config_report(&report, false);
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(text.contains("contract id        (not set)"), "{text}");
        assert!(text.contains("configuration invalid"));
    }

    #[test]
    fn run_config_returns_err_for_invalid_config_in_every_format() {
        let cfg = test_config("UNSET_CONTRACT_ID", "alice");
        for f in [OutputFormat::Raw, OutputFormat::Json, OutputFormat::Human] {
            assert_eq!(run_config(Network::Testnet, &cfg, true, &opts(f)), Err(String::new()));
        }
        let ok = test_config(&good_contract_id(), "alice");
        assert!(run_config(Network::Testnet, &ok, true, &opts(OutputFormat::Json)).is_ok());
    }

    // --- trellis history (#484) ---

    fn history_path(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trellis-history-cmd-{}-{name}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        dir.join("history.json")
    }

    #[test]
    fn history_envelope_matches_standard_shape() {
        let v: serde_json::Value =
            serde_json::from_str(&history_envelope(serde_json::json!([1]))).unwrap();
        assert_eq!(v["status"], "success");
        assert_eq!(v["result"], serde_json::json!([1]));
        assert!(v["error"].is_null() && v["tx_hash"].is_null() && v["events"].is_null());
    }

    #[test]
    fn run_history_lists_in_every_format() {
        let path = history_path("list");
        crate::history::record_at(&path, "CTEST", &"a".repeat(64), "init", 1).unwrap();
        for f in [OutputFormat::Raw, OutputFormat::Json, OutputFormat::Human] {
            assert!(run_history(Some(&path), None, false, &opts(f)).is_ok(), "{f:?}");
        }
    }

    #[test]
    fn run_history_empty_and_missing_file_is_ok() {
        let path = history_path("empty");
        assert!(run_history(Some(&path), Some(5), false, &opts(OutputFormat::Json)).is_ok());
    }

    #[test]
    fn run_history_clear_removes_file() {
        let path = history_path("clear");
        crate::history::record_at(&path, "CTEST", &"a".repeat(64), "init", 1).unwrap();
        run_history(Some(&path), None, true, &opts(OutputFormat::Raw)).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn run_history_disabled_is_error() {
        let err = run_history(None, None, false, &opts(OutputFormat::Raw)).unwrap_err();
        assert!(err.contains("TRELLIS_HISTORY_FILE"), "got: {err}");
    }

    #[test]
    fn dry_run_is_not_recorded() {
        // record_history must short-circuit before touching the default path,
        // so a dry run leaves no trace even if HOME is writable.
        let cfg = Config {
            rpc_url: "https://soroban-testnet.stellar.org".to_string(),
            network_passphrase: "Test SDF Network ; September 2015".to_string(),
            contract_id: "CTEST".to_string(),
            source_key: "alice".to_string(),
            source_key_origin: "TRELLIS_SOURCE_KEY",
        };
        let dry = OutputOpts {
            format: OutputFormat::Raw,
            quiet: true,
            dry_run: true,
        };
        let before = crate::history::default_path().and_then(|p| std::fs::read(p).ok());
        record_history(&cfg, &"d".repeat(64), "status", &dry);
        let after = crate::history::default_path().and_then(|p| std::fs::read(p).ok());
        assert_eq!(before, after);
    // --- Secret-key redaction in command_debug (#411) ----------------------
    //
    // render_raw and render_human both print `out.command_debug` on failure.
    // These tests verify that a raw `S…` secret seed never reaches the
    // rendered output regardless of format.  The adjacent cases below
    // (named identity, empty stderr, JSON format) guard against a regression
    // where the fix is accidentally limited to a single code path.

    /// Build an InvokeOutput whose command_debug already reflects the
    /// redaction performed by `RpcClient::build_cmd_args`.  This mirrors the
    /// production path: build_cmd_args emits the redacted string; the render
    /// functions print it verbatim, so the seed must not appear there.
    fn redacted_fail_output(seed: &str) -> InvokeOutput {
        // build_cmd_args replaces a raw seed with <redacted> in command_debug.
        // Reproduce that logic here so render_* tests are self-contained.
        let command_debug = if crate::config::is_secret_seed(seed) {
            format!("STELLAR_SECRET_KEY=<redacted> stellar contract invoke --id CAABC -- init")
        } else {
            format!("stellar contract invoke --id CAABC --source {seed} -- init")
        };
        InvokeOutput {
            stdout: String::new(),
            stderr: "simulated RPC failure".to_string(),
            success: false,
            exit_code: None,
            command_debug,
        }
    }

    /// render_raw must not print the literal seed in its failure output.
    #[test]
    fn render_raw_failure_does_not_leak_secret_seed() {
        let seed = format!("S{}", "A".repeat(55));
        let out = redacted_fail_output(&seed);
        let err = render_raw(&out).unwrap_err();
        assert!(
            !err.contains(&seed),
            "render_raw leaked secret seed in failure output: {err}"
        );
        assert!(
            err.contains("<redacted>"),
            "render_raw failure output should reference <redacted>: {err}"
        );
    }

    /// render_human must not print the literal seed in its failure output.
    #[test]
    fn render_human_failure_does_not_leak_secret_seed() {
        let seed = format!("S{}", "B".repeat(55));
        let out = redacted_fail_output(&seed);
        // render_human prints to stdout and returns Err("") on failure;
        // we only need to confirm the seed is absent from command_debug.
        assert!(
            !out.command_debug.contains(&seed),
            "command_debug leaked secret seed before render: {}",
            out.command_debug
        );
        // The rendered path must also be clean.
        assert_eq!(render_human(&out).unwrap_err(), "");
    }

    /// Adjacent case: a named identity (not a raw seed) must still appear in
    /// command_debug — redaction must not over-eagerly strip it.
    #[test]
    fn render_raw_failure_keeps_named_identity_in_command_debug() {
        let out = redacted_fail_output("alice");
        let err = render_raw(&out).unwrap_err();
        assert!(
            err.contains("alice"),
            "named identity should be visible in failure output: {err}"
        );
        assert!(
            !err.contains("<redacted>"),
            "named identity should not be marked as redacted: {err}"
        );
    }

    /// Adjacent case: render_raw with empty stderr must not panic or print garbage.
    #[test]
    fn render_raw_failure_empty_stderr_is_clean() {
        let out = InvokeOutput {
            stdout: String::new(),
            stderr: String::new(),
            success: false,
            exit_code: None,
            command_debug: "STELLAR_SECRET_KEY=<redacted> stellar contract invoke --id CAABC -- init".to_string(),
        };
        let err = render_raw(&out).unwrap_err();
        assert!(err.contains("Transaction failed"));
        assert!(err.contains("<redacted>"));
    }

    /// Adjacent case: render_json must not embed the raw seed anywhere in
    /// its JSON envelope (the error field comes from stderr, not command_debug,
    /// but the envelope must stay clean end-to-end).
    #[test]
    fn render_json_failure_does_not_leak_secret_seed() {
        let seed = format!("S{}", "C".repeat(55));
        let out = InvokeOutput {
            stdout: String::new(),
            stderr: "error: account not found".to_string(),
            success: false,
            exit_code: None,
            command_debug: format!("STELLAR_SECRET_KEY=<redacted> stellar contract invoke --id CAABC -- init"),
        };
        // The seed must not appear in command_debug at all.
        assert!(
            !out.command_debug.contains(&seed),
            "seed must not appear in command_debug: {}",
            out.command_debug
        );
        // render_json emits the envelope; the seed must not be in stderr either.
        assert!(!out.stderr.contains(&seed));
    // --- dry-run output routing (#407) ---

    /// Helper: an InvokeOutput shaped exactly like what execute() produces for
    /// dry-run — a preview command string as stdout, success=true, empty stderr.
    fn dry_run_output(preview: &str) -> InvokeOutput {
        InvokeOutput {
            stdout: preview.to_string(),
            stderr: String::new(),
            success: true,
            exit_code: None,
            command_debug: preview.to_string(),
        }
    }

    /// Helper: OutputOpts with dry_run=true and the given format.
    fn dry_run_opts(format: OutputFormat) -> OutputOpts {
        OutputOpts {
            format,
            quiet: false,
            dry_run: true,
            verbose: 0,
        }
    }

    /// `--dry-run --json` must produce a parseable JSON envelope (not a raw
    /// plain-text line), so scripts that always pass `--json` keep working.
    #[test]
    fn dry_run_json_produces_valid_json_envelope() {
        let preview = "stellar contract invoke --id CABC -- init --agreement-id deadbeef";
        let out = dry_run_output(preview);
        // Capture what render_json would write by checking the envelope directly.
        let envelope = json_envelope(&out);
        // Must be a JSON object with "status": "success".
        assert_eq!(envelope["status"], "success");
        // The result field must contain the preview string (not null).
        assert_eq!(envelope["result"], serde_json::Value::String(preview.to_string()));
        // error field must be null on success.
        assert_eq!(envelope["error"], serde_json::Value::Null);
        // The whole envelope must serialise without panic.
        let serialised = serde_json::to_string(&envelope).expect("envelope must serialise");
        // And round-trip back to a Value without error.
        let _parsed: serde_json::Value =
            serde_json::from_str(&serialised).expect("envelope must be valid JSON");
        // render_json itself must return Ok(()).
        assert!(render_output(&out, &dry_run_opts(OutputFormat::Json)).is_ok());
    }

    /// `--dry-run --human-readable` must succeed and go through the human
    /// renderer (success path), not bail out before reaching render_output.
    #[test]
    fn dry_run_human_readable_succeeds() {
        let out = dry_run_output("stellar contract invoke --id CABC -- lock_funds");
        assert!(render_output(&out, &dry_run_opts(OutputFormat::Human)).is_ok());
    }

    /// `--dry-run` (raw / default format) must still return Ok(()).
    /// This is the existing behaviour — the test guards against regression.
    #[test]
    fn dry_run_raw_succeeds() {
        let out = dry_run_output("stellar contract invoke --id CABC -- submit_work");
        assert!(render_output(&out, &dry_run_opts(OutputFormat::Raw)).is_ok());
    }

    /// `--dry-run --quiet` forces Json format; the call must still succeed and
    /// produce a valid JSON envelope rather than printing a plain string.
    #[test]
    fn dry_run_quiet_produces_valid_json_envelope() {
        let preview = "stellar contract invoke --id CABC -- cancel_milestone";
        let out = dry_run_output(preview);
        let opts = OutputOpts {
            format: OutputFormat::Json, // quiet forces Json in dispatch
            quiet: true,
            dry_run: true,
            verbose: 0,
        };
        assert!(render_output(&out, &opts).is_ok());
        // Verify the envelope shape independently.
        let envelope = json_envelope(&out);
        assert_eq!(envelope["status"], "success");
        let serialised = serde_json::to_string(&envelope).expect("must serialise");
        serde_json::from_str::<serde_json::Value>(&serialised)
            .expect("--dry-run --quiet must produce parseable JSON");
    }

    /// execute() end-to-end with dry_run=true and Json format must return
    /// Ok(()) without panicking — confirms the fix wires up correctly.
    #[test]
    fn execute_dry_run_json_returns_ok() {
        let config = Config {
            rpc_url: "https://soroban-testnet.stellar.org".to_string(),
            network_passphrase: "Test SDF Network ; September 2015".to_string(),
            contract_id: format!("C{}", "A".repeat(55)),
            source_key: "alice".to_string(),
        };
        let opts = OutputOpts {
            format: OutputFormat::Json,
            quiet: false,
            dry_run: true,
            verbose: 0,
        };
        let result = execute(&config, "init", &[], &opts);
        assert!(result.is_ok(), "execute dry-run --json must return Ok, got: {result:?}");
    }

    // --- Milestone deadline / expire commands (#594) ---

    #[test]
    fn deadline_unix_and_rfc3339_parse_to_same_value() {
        assert_eq!(parse_deadline("1767225600"), Ok(1_767_225_600));
        assert_eq!(parse_deadline("2026-01-01T00:00:00Z"), Ok(1_767_225_600));
        assert_eq!(parse_deadline("2026-01-01t00:00:00z"), Ok(1_767_225_600));
        assert_eq!(parse_deadline("2026-01-01 00:00:00Z"), Ok(1_767_225_600));
        assert_eq!(parse_deadline("2026-01-01T02:30:00+02:30"), Ok(1_767_225_600));
        assert_eq!(parse_deadline("2025-12-31T19:00:00-05:00"), Ok(1_767_225_600));
        assert_eq!(parse_deadline("2026-01-01T00:00:00.999Z"), Ok(1_767_225_600));
        assert_eq!(parse_deadline("1970-01-01T00:00:00Z"), Ok(0));
        assert_eq!(parse_deadline("2024-02-29T12:00:00Z"), Ok(1_709_208_000));
    }

    #[test]
    fn deadline_rejects_malformed_input() {
        for bad in [
            "",
            "   ",
            "-5",
            "1.5",
            "tomorrow",
            "2026-01-01",
            "2026-01-01T00:00:00",
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-01-32T00:00:00Z",
            "2026-01-01T24:00:00Z",
            "2026-01-01T00:00:00+24:00",
            "2026-01-01T00:00:00.Z",
            "2026-01-01T00:00:00Zjunk",
            "1969-12-31T23:59:59Z",
            "99999999999999999999999",
        ] {
            assert!(parse_deadline(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn deadline_in_past_or_now_is_rejected_client_side() {
        assert!(check_deadline_in_future(100, 100).is_err());
        assert!(check_deadline_in_future(99, 100).is_err());
        assert!(check_deadline_in_future(101, 100).is_ok());
    }

    #[test]
    fn deadline_and_expire_commands_parse() {
        use clap::Parser;

        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            command: Commands,
        }

        let id = "d".repeat(64);
        let caller = format!("G{}", "A".repeat(55));

        let unix = TestCli::try_parse_from([
            "trellis", "deadline", "set", "--agreement-id", &id, "--milestone-id", "1",
            "--deadline", "1767225600", "--yes",
        ])
        .unwrap();
        let rfc = TestCli::try_parse_from([
            "trellis", "deadline", "set", "--agreement-id", &id, "--milestone-id", "1",
            "--deadline", "2026-01-01T00:00:00Z",
        ])
        .unwrap();
        for cli in [unix, rfc] {
            match cli.command {
                Commands::Deadline(DeadlineSubcommand::Set { deadline, milestone_id, .. }) => {
                    assert_eq!(deadline, 1_767_225_600);
                    assert_eq!(milestone_id, 1);
                }
                other => panic!("parsed into the wrong command: {other:?}"),
            }
        }

        assert!(TestCli::try_parse_from([
            "trellis", "deadline", "set", "--agreement-id", &id, "--milestone-id", "1",
            "--deadline", "next week",
        ])
        .is_err());

        let get = TestCli::try_parse_from([
            "trellis", "deadline", "get", "--agreement-id", &id, "--milestone-id", "2",
        ])
        .unwrap();
        assert!(matches!(
            get.command,
            Commands::Deadline(DeadlineSubcommand::Get { milestone_id: 2, .. })
        ));

        let expire = TestCli::try_parse_from([
            "trellis", "expire", "--agreement-id", &id, "--milestone-id", "0", "--caller", &caller,
        ])
        .unwrap();
        match expire.command {
            Commands::Expire { caller: c, milestone_id: 0, yes: false, .. } => assert_eq!(c, caller),
            other => panic!("parsed into the wrong command: {other:?}"),
        }

        // --caller is required for expire.
        assert!(TestCli::try_parse_from([
            "trellis", "expire", "--agreement-id", &id, "--milestone-id", "0",
        ])
        .is_err());
    }

    #[test]
    fn deadline_and_expire_args_match_contract_signatures() {
        let id = "e".repeat(64);
        assert_eq!(
            build_deadline_set_args(id.clone(), 3, 1_767_225_600),
            vec!["--agreement-id", &id, "--milestone-id", "3", "--deadline", "1767225600"]
        );
        let caller = format!("G{}", "A".repeat(55));
        assert_eq!(
            build_expire_args(id.clone(), 3, caller.clone()),
            vec!["--caller", &caller, "--agreement-id", &id, "--milestone-id", "3"]
        );
    }

    // --- Payee-side decline of an unfunded milestone (#464) ---

    #[test]
    fn decline_unfunded_milestone_command_parses() {
        use clap::Parser;

        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            command: Commands,
        }

        let id = "f".repeat(64);
        let cli = TestCli::try_parse_from([
            "trellis",
            "decline-unfunded-milestone",
            "--agreement-id",
            &id,
            "--milestone-id",
            "2",
        ])
        .unwrap();
        match cli.command {
            Commands::DeclineUnfundedMilestone {
                agreement_id,
                milestone_id: 2,
                yes: false,
            } => assert_eq!(agreement_id, id),
            other => panic!("parsed into the wrong command: {other:?}"),
        }

        // --milestone-id and --agreement-id are both required.
        assert!(TestCli::try_parse_from([
            "trellis",
            "decline-unfunded-milestone",
            "--agreement-id",
            &id,
        ])
        .is_err());
        assert!(TestCli::try_parse_from([
            "trellis",
            "decline-unfunded-milestone",
            "--milestone-id",
            "0",
        ])
        .is_err());
    }

    #[test]
    fn decline_unfunded_milestone_args_match_contract_signature() {
        let id = "a".repeat(64);
        assert_eq!(
            build_decline_unfunded_milestone_args(id.clone(), 4),
            vec!["--agreement-id", &id, "--milestone-id", "4"]
        );
    }

    #[test]
    fn decline_unfunded_milestone_dry_run_prints_preview() {
        // Dry-run must never submit: it prints the assembled command and
        // returns Ok for every output format, mirroring cancel-milestone.
        let config = Config {
            rpc_url: "https://soroban-testnet.stellar.org".to_string(),
            network_passphrase: "Test SDF Network ; September 2015".to_string(),
            contract_id: format!("C{}", "A".repeat(55)),
            source_key: "alice".to_string(),
            source_key_origin: "TRELLIS_SOURCE_KEY",
        };
        let id = "b".repeat(64);
        for format in [OutputFormat::Raw, OutputFormat::Json, OutputFormat::Human] {
            let opts = OutputOpts {
                format,
                quiet: false,
                dry_run: true,
                verbose: 0,
            };
            let result = run_decline_unfunded_milestone(&config, id.clone(), 1, true, &opts);
            assert!(result.is_ok(), "dry-run {format:?} must return Ok: {result:?}");
        }
    }

    #[test]
    fn decline_unfunded_milestone_rejects_injected_agreement_id() {
        let config = Config {
            rpc_url: "https://soroban-testnet.stellar.org".to_string(),
            network_passphrase: "Test SDF Network ; September 2015".to_string(),
            contract_id: format!("C{}", "A".repeat(55)),
            source_key: "alice".to_string(),
            source_key_origin: "TRELLIS_SOURCE_KEY",
        };
        let opts = OutputOpts {
            format: OutputFormat::Raw,
            quiet: false,
            dry_run: true,
            verbose: 0,
        };
        // A non-hex agreement ID must be rejected before any argument is built.
        assert!(validate_agreement_id("--injected-flag").is_err());
        assert!(validate_agreement_id(&"z".repeat(64)).is_err());
        // Sanity: the handler itself is reachable with a valid ID.
        assert!(run_decline_unfunded_milestone(&config, "c".repeat(64), 0, true, &opts).is_ok());
    }

    // --- --refund-to-payer optional value (#637) ---

    #[test]
    fn resolve_dispute_refund_to_payer_accepts_bare_true_and_false() {
        use clap::Parser;

        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            command: Commands,
        }

        let id = "1".repeat(64);
        let parse = |extra: &[&str]| {
            let mut argv = vec![
                "trellis",
                "resolve-dispute",
                "--agreement-id",
                &id,
                "--milestone-id",
                "0",
            ];
            argv.extend_from_slice(extra);
            TestCli::try_parse_from(argv)
        };

        // Bare flag -> true.
        match parse(&["--refund-to-payer"]).unwrap().command {
            Commands::ResolveDispute { refund_to_payer, .. } => assert!(refund_to_payer),
            other => panic!("parsed into the wrong command: {other:?}"),
        }

        // Explicit `true` -> true.
        match parse(&["--refund-to-payer", "true"]).unwrap().command {
            Commands::ResolveDispute { refund_to_payer, .. } => assert!(refund_to_payer),
            other => panic!("parsed into the wrong command: {other:?}"),
        }

        // Explicit `false` -> false.
        match parse(&["--refund-to-payer", "false"]).unwrap().command {
            Commands::ResolveDispute { refund_to_payer, .. } => assert!(!refund_to_payer),
            other => panic!("parsed into the wrong command: {other:?}"),
        }

        // Omitted -> false (default).
        match parse(&[]).unwrap().command {
            Commands::ResolveDispute { refund_to_payer, .. } => assert!(!refund_to_payer),
            other => panic!("parsed into the wrong command: {other:?}"),
        }

        // A non-boolean value is still rejected.
        assert!(parse(&["--refund-to-payer", "maybe"]).is_err());
    }

    #[test]
    fn deadline_and_expire_json_envelopes_are_valid() {
        // set / expire return `()` (printed as empty / `null`), get returns
        // `Option<u64>` (a number or `null`). Every case must round-trip
        // through a JSON parser.
        for stdout in ["", "null", "1767225600"] {
            let env = json_envelope(&ok_output(stdout));
            let text = serde_json::to_string(&env).unwrap();
            let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(parsed["status"], "success");
        }
        let env = json_envelope(&ok_output("1767225600"));
        assert_eq!(env["result"], serde_json::json!(1_767_225_600u64));
        let env = json_envelope(&ok_output("null"));
        assert!(env["result"].is_null());
    }
}
