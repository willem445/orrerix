//! Personas: how a persona's contract is carried and injected, the tools-gap
//! checks, the block contract text, and the generated per-CLI agent files.
//! Design note: `docs/design/orchestration.md`.
//!
//! Moved out of `orchestration/mod.rs` verbatim by #3498 P4
//! (`docs/design/module-layout.md`). Outbound edges (#888): no `tauri`,
//! `PtyManager`, `OrchRegistry` or other `src-tauri` module. Sibling files it
//! calls: `clis/copilot.rs`, `clis/mod.rs`, `kickoff.rs`.

use super::*;

/// Round 8 review (N1/N2, rev-16): WHAT of a block's durable role material
/// actually rides an agent's CLI system-prompt layer — replaces the lossy
/// `contract_on_system_layer: bool` this PR carried through round 8's own
/// B1 fix. The bool collapsed a real THREE-state fact into two: "full
/// contract" and "kickoff only" were both real, distinct states before
/// round 8 (Claude vs. everything else), but round 8's Copilot slimming
/// introduced a genuine THIRD state — mechanics core + a pointer, durable
/// but not complete — and the bool forced it into `false`/"nothing durable"
/// alongside the true kickoff-only cases, which is what made every Copilot
/// compaction re-embed the full ~58-60KB instructions file via VERBOSE
/// reinjection: exactly the cost a compaction is supposed to reclaim, and
/// counter to round 5's own user-directed slimming. rev-16 also named the
/// staleness this caused as a 3-round pattern on this PR (the [`AgentEntry::
/// contract_carrier`] doc and the `to_reinject` processing comment both
/// described a binary fact a bool could still technically hold, even after
/// round 8 changed what was actually true) — an enum makes the docs
/// structurally unable to describe a state that doesn't exist.
///
/// Not persisted: `AgentEntry` (where this rides at runtime) derives only
/// `Clone, Debug` — no `Serialize`/`Deserialize` — and is never written to
/// disk. The one roster structure that IS persisted, [`AgentRecord`]
/// (`agents.json`), does not carry this fact at all; it is recomputed fresh
/// by `persona_inject` on every spawn and every resume. So there is no
/// serde migration surface for this field to get wrong — checked, not
/// assumed, before concluding no compat shim was needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContractCarrier {
    /// The FULL contract ([`block_contract_text`]: mechanics + the complete
    /// role template, persona folded in) rides the system-prompt layer
    /// verbatim. Every Claude block, either path (`--agent <generated
    /// file>` or the `--append-system-prompt-file` fallback — both are
    /// launch-time system-prompt construction, not a conversation-history
    /// artifact a compaction could touch).
    SystemLayerFull,
    /// Only the non-negotiable CORE (identity + `mechanics_core` + persona,
    /// if any, + a pointer to the full instructions file — see
    /// `copilot_agent_body`'s doc) rides the system-prompt layer. Copilot's
    /// generated-wrapper happy path, as of round 8: durable, but
    /// deliberately incomplete, because the full contract routinely blows
    /// GitHub's documented body cap.
    SystemLayerCore,
    /// Nothing loomux-authored is durable on the system-prompt layer for
    /// this agent — at most the kickoff prompt got a copy, once, of
    /// whatever a workflow persona supplied. A Copilot block on a
    /// user-authored native `.github/agents/*.md` persona (only the user's
    /// OWN file rides `--agent`, never loomux's contract — the documented
    /// #416 residual gap), the `~/.copilot/agents`-unwritable fallback, and
    /// an over-cap generated body the round-8 write guard refused to write.
    KickoffOnly,
}

impl Default for ContractCarrier {
    /// The safest assumption when nothing else is known: treat an agent as
    /// if it has NOTHING durable, same as the pre-enum bool's `false`
    /// default — a false "nothing durable" wastes a verbose re-embed at
    /// worst; a false "fully durable" would silently drop a contract.
    fn default() -> Self {
        Self::KickoffOnly
    }
}

/// A block's durable role CONTRACT plus any workflow persona, compiled down to
/// what each agent CLI can actually consume (#222, restructured #416, moved
/// off argv onto a file for Claude in round #417 correction 6).
///
/// **Both CLIs are symmetric now, as of round 6** — each has its own native
/// `--agent <name>` flag resolving a NAME against a known user-level
/// directory (`~/.claude/agents` / `~/.copilot/agents`), so engaging one
/// needs either a file the user already wrote (`.github/agents/*.md`,
/// Copilot only — Claude has no equivalent repo-authored convention) or one
/// loomux generates itself into the CLI's OWN user-level agent directory
/// (never the repo's `.github/agents/`, which would dirty the user's git
/// tree). Before round 6, Claude was the odd one out — it took a definition
/// INLINE (`--agents '<json>' --agent <id>`), which is exactly what put the
/// full contract on argv and blew Windows `CreateProcessW`'s 32,767-character
/// limit once #416 widened that payload from a short persona to loomux's own
/// template prose. Hence:
///
/// | block persona | claude | copilot |
/// |---|---|---|
/// | none | contract → generated file + `--agent` | slim (mechanics core + pointer) → generated file + `--agent` |
/// | `prompt:` (inline) | contract+persona → generated file + `--agent` | slim+persona → generated file + `--agent` |
/// | `profile: .github/agents/x.md` | n/a — Claude has no repo-authored persona convention | `--agent x` (native, unwrapped — see `persona_inject`) |
///
/// **Round 8:** Copilot's row is no longer symmetric with Claude's — GitHub's
/// own custom-agents-configuration reference caps the generated file's BODY
/// at 30,000 characters (documented; Claude has no such cap), and the FULL
/// contract routinely exceeds it (the default roster's own orchestrator
/// measured 58,633 chars). Copilot's generated file now carries a SLIM
/// composition (`copilot_agent_body`: identity + `mechanics_core` + persona,
/// if any, via the same [`block_contract_text`] framing, + a pointer to the
/// full instructions file) instead of the raw contract — a per-CLI
/// composition decision, not a universal thinning; Claude's row is
/// unchanged. Copilot's row carries `ContractCarrier::SystemLayerCore` as
/// of this split — a real durable state, distinct from `KickoffOnly` (see
/// that enum's doc).
///
/// (Claude's write-failure fallback — `~/.claude/agents` unwritable — is
/// `--append-system-prompt-file <instructions file>`, not shown above; still
/// a file, never argv. Copilot's write-failure fallback is a kickoff-text
/// paste, the one case where the contract does NOT reach the system-prompt
/// layer at all — `ContractCarrier::KickoffOnly`.)
///
/// Before #416, the `none` row emitted nothing at all on either CLI (the
/// pre-#222 command, byte for byte) and the built-in mechanics/template body
/// never reached a system-prompt layer on ANY row — only a repo's own persona
/// text did. `contract` (see [`block_contract_text`]) closes that: it is
/// ALWAYS present and ALWAYS what rides on Claude's native custom-agent
/// mechanism (round 8 note above: Copilot's own generated file carries a
/// slim COMPOSITION derived from the same inputs, not `contract` directly),
/// with a configured persona folded in as an addendum rather than the sole
/// payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersonaInject {
    /// Claude `--agent <name>`: activates a loomux-generated
    /// `~/.claude/agents/<name>.md` FILE carrying [`block_contract_text`]'s
    /// output (round #417 correction 6; see `OrchRegistry::
    /// write_claude_agent_file`). **Never paired with `claude_agents_json`
    /// (removed this round) — the contract travels by FILE now, never argv.**
    /// The doc's own CLI reference confirms `--agent <name>` alone starts a
    /// session "where the main thread itself takes on that subagent's
    /// system prompt... replac[ing] the default Claude Code system prompt
    /// entirely" when the name resolves against `~/.claude/agents/` or
    /// `.claude/agents/` — the exact file-based mechanism Copilot's
    /// `~/.copilot/agents` precedent already established, now mirrored for
    /// Claude instead of the pre-round-6 inline-JSON flag. `None` only when
    /// `write_claude_agent_file` fails (directory unwritable) — see
    /// `claude_append_system_prompt_file` for that fallback.
    pub claude_agent: Option<String>,
    /// Claude `--append-system-prompt-file <path>`: the fallback ONLY when
    /// `write_claude_agent_file` fails. Points at the SAME instructions file
    /// `write_instruction_files` already reliably writes to the group's own
    /// state dir (never a second file loomux has to invent or clean up) —
    /// docs-confirmed to "load additional system prompt text from a file and
    /// append to the default prompt", so this stays system-prompt-layer
    /// durable (`ContractCarrier::SystemLayerFull`) even in this rare path,
    /// unlike Copilot's equivalent fallback (which has no such flag and
    /// degrades to a kickoff-only paste). Round 8 review (N3b, widened by
    /// rev-18): the instructions file this points at is the MECHANICS/
    /// template body only — a block's actual persona TEXT never lands
    /// there (only in `contract`, which is what failed to write) — true in
    /// EITHER persona mode, so this combination (write failure + any
    /// non-empty persona) is audited (`claude-fallback-persona-dropped`)
    /// at the `persona_inject` call site. Never set together with
    /// `claude_agent`.
    pub claude_append_system_prompt_file: Option<PathBuf>,
    /// Copilot `--agent <name>` — either a user-authored `.github/agents/*.md`
    /// (native, unwrapped) or a loomux-generated `~/.copilot/agents/*.agent.md`
    /// (#416; see `OrchRegistry::write_copilot_agent_file`) carrying a SLIM
    /// composition as of round 8 (`copilot_agent_body`), not the raw
    /// contract — see that function's doc for why. loomux never writes a
    /// generated file into the repo's own `.github/agents/` (see
    /// `profiles::is_copilot_native`).
    pub copilot_agent: Option<String>,
    /// opencode `--agent <handle>` (#722): selects the agent entry loomux
    /// declared in the config document it delivers by environment variable —
    /// the third "native custom-agent flag, file-backed" shape, differing from
    /// claude's and copilot's only in that the DEFINITION rides an env-borne
    /// document instead of a file in a CLI-owned directory, while the contract
    /// itself still rides a file ([`Self::opencode_prompt_file`]).
    ///
    /// `None` when that file could not be written — in which case the config
    /// document declares no agent either, because an `--agent` naming an entry
    /// that does not exist does not fail: it warns and falls back to `build`,
    /// the most permissive agent there is. Containment does not rest on this
    /// flag for exactly that reason (see [`OPENCODE_PERMISSION_ENV`]).
    pub opencode_agent: Option<String>,
    /// The file [`Self::opencode_agent`]'s entry points its `prompt` at, via
    /// opencode's `{file:…}` reference. Written under the group's own state
    /// dir — never into the repo's `.opencode/agents/`, which would dirty the
    /// user's git tree with files they did not write, and never into a
    /// per-user CLI directory, which would need an orphan sweep; a group's
    /// files go when the group does.
    pub opencode_prompt_file: Option<PathBuf>,
    /// pi `--append-system-prompt <path>` (#2126) — the block's full contract,
    /// by FILE.
    ///
    /// The fourth shape, and the only one of the four that is not a *named*
    /// custom agent: pi has no `--agent` equivalent at all, so there is
    /// nothing to name and nothing to resolve — the contract is appended to
    /// pi's own system prompt directly. That makes it the SIMPLEST of the four
    /// and still `ContractCarrier::SystemLayerFull`: the flag is launch-time
    /// system-prompt construction, not a conversation-history artifact a
    /// compaction could touch, exactly like claude's
    /// [`Self::claude_append_system_prompt_file`].
    ///
    /// A file rather than argv text, although pi's flag accepts either: the
    /// contract is many KB and Windows `CreateProcessW`'s 32,767-character
    /// command-line limit made that a real, demo-blocking bug once (#417).
    /// Only the path reaches argv.
    ///
    /// `None` when the file could not be written — the group dir is
    /// unwritable. The pane then launches with no flag (audited
    /// `pi-contract-file-unwritable`, carrier `KickoffOnly`) rather than with
    /// a flag pointing at a file that is not there.
    pub pi_append_system_prompt_file: Option<PathBuf>,
    /// codex `developer_instructions` (#2515 C1) — the block's full contract,
    /// **by VALUE**, and the fifth of the five persona shapes.
    ///
    /// It is the only one that is not a path, and that is forced rather than
    /// chosen: codex has no `--append-system-prompt`, no `--agent`, and no
    /// `developer_instructions_file`. `model_instructions_file` exists and is
    /// the wrong knob — it REPLACES codex's built-in prompt rather than adding
    /// to it, which would take the agent's own tool discipline away in order
    /// to give it a role. So the contract travels as a key in the profile file
    /// `write_codex_profile` writes, and the escaping that makes an arbitrary
    /// contract safe in TOML is `toml_basic_escape`'s job.
    ///
    /// Carrying KB of text in a struct field rather than a path costs nothing
    /// here: it never reaches argv (Windows `CreateProcessW`'s 32,767-character
    /// limit, #417, is what makes the other four paths), only a file loomux
    /// writes in the same call.
    ///
    /// `ContractCarrier::SystemLayerFull`, and that is measured rather than
    /// assumed. The key is documented as "inserted as a `developer` role
    /// message", which sounds like conversation history a compaction would
    /// eat — but codex reads it from CONFIG into every `TurnContext` and
    /// re-inserts it through `build_initial_context_with_world_state` on the
    /// compaction path itself (`start_new_context_window` →
    /// `replace_compacted_history`). So a compacted codex pane recovers its
    /// contract from this file with loomux doing nothing, which is exactly what
    /// the `SystemLayerFull` tier claims.
    ///
    /// `None` when there is no contract to deliver.
    pub codex_developer_instructions: Option<String>,
    /// Extra pre-approved tool patterns from the persona's `allow:`. Widens
    /// only *within* the capability class: deny rules beat allow rules on both
    /// CLIs, so this can never re-grant what the block's `kind` denies.
    pub extra_allow: Vec<String>,
    /// Persona body for the **kickoff-prompt fallback** — reached only when
    /// `~/.copilot/agents` is unwritable (the generated file above is the
    /// normal #416 path). Delivered as text in the kickoff, which every CLI
    /// reads. Claude has no equivalent: its own write-failure fallback
    /// (`claude_append_system_prompt_file`) never needs one.
    pub kickoff: Option<String>,
    /// WHAT of the block's durable role material rides this agent's
    /// system-prompt layer — see [`ContractCarrier`]'s own doc for the
    /// three states and round 8's rev-16 finding about why this used to be
    /// a lossy bool. `SystemLayerFull` for every Claude block (either
    /// generation path); `SystemLayerCore` for Copilot's generated-wrapper
    /// happy path (round 8); `KickoffOnly` for a Copilot native persona,
    /// an unwritable `~/.copilot/agents`, or an over-cap body the write
    /// guard refused. Consumed post-spawn by `compact_reinjection_notice`'s
    /// three-way shape choice (round #417 correction 5, revised round 8):
    /// `SystemLayerFull` → slim (nothing to re-embed or point at);
    /// `SystemLayerCore` → pointer (re-read the full instructions file, no
    /// embed — the compaction can only dilute what the core DOESN'T
    /// already durably hold); `KickoffOnly` → verbose (embed the full
    /// contract read back from the instructions file — the true fallback,
    /// nothing else is durable).
    pub contract_carrier: ContractCarrier,
    /// Human-facing notices this compilation produced (#802), surfaced in the
    /// `spawn_agent` reply as well as in the audit log.
    ///
    /// The audit alone was not enough, and that is the whole lesson of #802:
    /// the failure it describes — a persona's `tools:` filter silently
    /// stripping loomux's own MCP server from the delegate — cost three rounds
    /// precisely because nothing said it out loud at spawn time. Whoever asked
    /// for the spawn is the party that can fix the file, so the notice goes
    /// back to them and not only to a log nobody reads mid-incident.
    pub warnings: Vec<String>,
}

