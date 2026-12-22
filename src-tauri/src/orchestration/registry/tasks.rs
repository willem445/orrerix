//! The task board: reading and writing the group's board (`tasks`,
//! `write_tasks`, the `upsert_task*`/`delete_task*` family), its status
//! transitions (`start_task`, `approve_task`, `request_changes`, …), the
//! WIP limits it paces work with (`board_policy`, `wip_rows`,
//! `notify_wip_crossing`), and the progress notes a delegate's report leaves
//! on its row (`report_task_note`), as an `impl OrchRegistry` block (#3498).
//! The board is `docs/design/task-hierarchy.md`; WIP limits are
//! `docs/design/board-wip.md`.

use super::*;

impl OrchRegistry {
    // ---------- task board ----------

    pub fn tasks(&self, group: &GroupId) -> Vec<Task> {
        self.tasks_or_err(group).unwrap_or_default()
    }

    /// The board, with a read or parse failure kept DISTINCT from an empty board
    /// (#1966 rev-final N2). `tasks()` is this function with the distinction
    /// thrown away, which is right for every caller that has nothing different to
    /// do about it — and wrong for the one that would otherwise tell a delegate
    /// "there was no matching row" when the truth is "I could not look".
    ///
    /// **A MISSING file is not a failure**: a group that has never written a board
    /// has none, and that is the ordinary empty case. Anything else — an
    /// unreadable file, a partial or malformed one — is an error.
    fn tasks_or_err(&self, group: &GroupId) -> Result<Vec<Task>, String> {
        match fs::read_to_string(self.group_dir(group).join("tasks.json")) {
            // NOTE: neither message names the board FILE, and that is not
            // stylistic — `tests/pathseg.rs` default-denies an interpolation
            // sharing a `format!` template with a file-extension literal, and a
            // `SANCTIONED` entry is only for a binding that really is a
            // `PathSegment`. Writing the argument down is the point of that
            // test, and there is no argument to write here.
            Ok(s) => serde_json::from_str(&s).map_err(|e| format!("the task board could not be parsed: {e}")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("the task board could not be read: {e}")),
        }
    }

    /// Compact rows for the MCP `list_tasks` tool (#245) — see `TaskSummary`.
    /// Projected board-at-a-time, not task-at-a-time, because `ready` (#582)
    /// is a property of a task plus its dependencies' statuses. Unfiltered:
    /// callers that need the done-row cap applied use
    /// `task_summaries_for_list_tasks` instead — this one stays the plain
    /// full-board projection existing callers (tests included) already rely
    /// on returning every row.
    pub fn task_summaries(&self, group: &GroupId) -> Vec<TaskSummary> {
        board_summaries(&self.tasks(group))
    }

    /// The MCP `list_tasks` tool's actual read path (#865): full board when
    /// `include_all`, every non-`done` row when `hot_only` (#1684 — the
    /// per-wake re-sync wants no done rows at all, cap or not, with the
    /// dropped count still reported so a hot board is never mistaken for the
    /// whole one), else `done` rows capped at `LIST_TASKS_DONE_CAP` —
    /// newest by `updated_ms` — with the omitted count returned alongside so
    /// the caller can say so rather than silently truncating. The hot arm IS
    /// `filter_done_rows` at a cap of 0 (one keep/drop rule, not two that can
    /// drift); the include_all/hot_only contradiction is refused one layer
    /// up, at the dispatch that parses the flags.
    pub fn task_summaries_for_list_tasks(&self, group: &GroupId, include_all: bool, hot_only: bool) -> (Vec<TaskSummary>, usize) {
        let rows = self.task_summaries(group);
        if include_all {
            (rows, 0)
        } else if hot_only {
            // A cap of 0 keeps nothing done and omits the lot — exactly the
            // hot read, with filter_done_rows's arithmetic already pinned by
            // its own unit tests above and below the cap.
            filter_done_rows(rows, 0)
        } else {
            filter_done_rows(rows, LIST_TASKS_DONE_CAP)
        }
    }
    /// The group's derived current sprint (#1272) — see `current_sprint`.
    ///
    /// Reads the WHOLE board deliberately, not the rows `list_tasks` is about
    /// to return: those are capped for done rows (`LIST_TASKS_DONE_CAP`), and
    /// deriving a board-level answer from a deliberately partial view is the
    /// kind of coupling that is correct today and silently wrong the first time
    /// the cap changes what it drops.
    pub fn current_sprint_for(&self, group: &GroupId) -> Option<u32> {
        current_sprint(&self.tasks(group))
    }

    /// One full task (including its capped note history) by id — the detail
    /// view `list_tasks`'s compact rows point at (#245).
    pub fn get_task(&self, group: &GroupId, id: &str) -> Option<Task> {
        self.tasks(group).into_iter().find(|t| t.id == id)
    }

    pub(in crate::orchestration) fn write_tasks(&self, group: &GroupId, tasks: &[Task]) -> Result<(), String> {
        let dir = self.group_dir(group);
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // Atomic replace: the incident that filed #133 was a disk-full
        // `fs::write` here that truncated tasks.json and destroyed the live
        // board. All callers hold `tasks_lock`, so writes are serialized.
        let body = serde_json::to_string_pretty(tasks).unwrap();
        atomic_write(&dir.join("tasks.json"), body.as_bytes()).map_err(|e| e.to_string())?;
        self.emit_tasks_changed(group);
        Ok(())
    }

    fn emit_tasks_changed(&self, group: &GroupId) {
        if let Some(app) = self.app.lock_safe().clone() {
            let _ = app.emit("orch-tasks-changed", json!({ "group_id": group }));
        }
    }

    /// An **agent-origin** board write — the MCP `upsert_task` tool's path, and
    /// the default for anything that does not say otherwise. See
    /// [`WriteOrigin`] for why the strict posture is the unnamed one, and
    /// [`Self::upsert_task_from`] for what the write actually does.
    pub fn upsert_task(
        &self,
        group: &GroupId,
        actor: &str,
        id: Option<&str>,
        patch: TaskPatch,
    ) -> Result<Task, String> {
        self.upsert_task_from(group, WriteOrigin::Agent, actor, id, patch)
    }

    /// A **human-origin** board write — the board pane's own edits, and the
    /// registry actions that pane drives (approve, request changes, proceed).
    ///
    /// The only thing this changes is that a WIP limit can warn but never
    /// refuse (#1175): the board's authority is the human's, not a queue
    /// discipline — the same reason `claim` is deliberately not exposed on the
    /// human's board command — and a limit a human declared for their agents
    /// must not bounce the human who declared it.
    pub fn upsert_task_by_human(
        &self,
        group: &GroupId,
        actor: &str,
        id: Option<&str>,
        patch: TaskPatch,
    ) -> Result<Task, String> {
        self.upsert_task_from(group, WriteOrigin::Human, actor, id, patch)
    }

    /// Create (id = None, title required) or edit a task. Notes append; all
    /// other patch fields replace. Returns the resulting task.
    ///
    /// Link edits and a `claim` (#582) are validated against the WHOLE board
    /// before any field is written, and nothing is persisted until
    /// `write_tasks` at the bottom — so every rejection below leaves the board
    /// exactly as it was, inside the one `tasks_lock` this method already held.
    /// The WIP check (#1175) is the last of those validations and obeys the
    /// same rule: a refused entry writes nothing at all.
    pub fn upsert_task_from(
        &self,
        group: &GroupId,
        origin: WriteOrigin,
        actor: &str,
        id: Option<&str>,
        patch: TaskPatch,
    ) -> Result<Task, String> {
        if let Some(s) = patch.status.as_deref() {
            if !TASK_STATUSES.contains(&s) {
                return Err(format!("invalid status {s:?} — use one of {}", TASK_STATUSES.join(" | ")));
            }
        }
        // The level is validated against the closed VOCABULARY here, like the
        // status (#958) — where it sits on the ladder is judged further down,
        // inside the lock, because that needs the whole board (#1156). The
        // EMPTY string is not an invalid kind, it is the clear — the `pr` rule
        // — so it has to pass here to reach the apply below.
        if let Some(k) = patch.kind.as_deref().map(str::trim) {
            if !k.is_empty() && !TASK_KINDS.contains(&k) {
                return Err(format!("invalid kind {k:?} — use one of {}", TASK_KINDS.join(" | ")));
            }
        }
        // The description is validated HERE, beside the status and kind checks
        // and before the lock, for the reason the whole method obeys: nothing
        // is written until `write_tasks` at the bottom, and a refusal that has
        // not touched the board is the cheapest kind (#3261).
        //
        // It is checked in CHARACTERS rather than bytes, because the cap is a
        // promise to a human counting sentences: a byte cap would refuse a
        // 260-character description written in an em-dash-and-accents style
        // this repo writes in constantly, while accepting 500 ASCII ones.
        //
        // Control characters are refused rather than stripped, for the reason
        // the over-length case is refused rather than cut: a caller who pasted
        // a three-line paragraph should be told the field is one, not have two
        // of the lines silently welded together. `	` is included — the board
        // paints this as a single line, where a tab is invisible width.
        if let Some(d) = patch.description.as_deref().map(str::trim) {
            let n = d.chars().count();
            if n > MAX_TASK_DESCRIPTION {
                return Err(format!(
                    "description is {n} characters — at most {MAX_TASK_DESCRIPTION}. It is one or two sentences saying what the row IS; put the detail in a note or a grounding link."
                ));
            }
            if let Some(c) = d.chars().find(|c| c.is_control()) {
                return Err(format!(
                    "description must be one line of plain text — it carries the control character {c:?}. Put anything that needs its own paragraph in a note."
                ));
            }
        }
        // NO sprint check sits here, beside the status and kind ones, and that
        // is deliberate rather than an omission (#1272). Nothing is left to
        // check by the time a patch reaches this method:
        //
        //  - negatives and fractions cannot be represented — `TaskPatch::sprint`
        //    is `Option<u32>`, and the wire parsers refuse them before that
        //    (`arg_sprint`'s `as_u64` in mcp.rs; serde's own `u32` decode on the
        //    human command). A caller that typo'd gets an error naming the
        //    shape, not a silent no-op;
        //  - 0 is the one representable value that is not a legal sprint, and it
        //    is not invalid — it is the CLEAR, the numeric counterpart of the
        //    empty string on `pr`/`kind`. It is consumed by the `.filter` at the
        //    apply below, which is the only place that needs to know.
        //
        // Nothing else about a sprint is validated, here or anywhere: sprint
        // numbers need not be contiguous, need not start at 1, and a row may
        // sit in a sprint far ahead of every other. `current_sprint` derives
        // from whatever the rows say, so there is no board-level invariant to
        // keep and no ordering the board could be wrong about.
        // Same shape as the claim check below, and for the same reason: a row
        // this call is CREATING has no prior arrays to have changed under
        // anybody, so a token can only ever be a caller mistake. Refuse it where
        // the caller can see it rather than ignoring an argument they passed on
        // purpose (#1349).
        if patch.expect_link_etag.is_some() && id.is_none() {
            return Err(
                "expect_link_etag guards an EXISTING task's links against a concurrent edit — \
                 a task being created has none. Drop it, or pass the id you meant to edit."
                    .into(),
            );
        }
        if patch.claim {
            // A claim is a guarded transition on an EXISTING row: the guards
            // (queued, unclaimed-or-mine, deps met) are the whole point, and a
            // task being created has none of that state to guard.
            if id.is_none() {
                return Err("claim needs the id of an existing task".into());
            }
            // Claiming IS the status transition. Silently overriding a
            // conflicting `status` in the same call would make one of the two
            // arguments a lie, so say so instead.
            if let Some(s) = patch.status.as_deref() {
                if s != "in-progress" {
                    return Err(format!(
                        "claim sets status to in-progress — it cannot also set status {s:?}"
                    ));
                }
            }
        }
        // Read the board policy BEFORE taking `tasks_lock`, the way `with_locks`
        // reads `lock_resources` before taking the lock table (#1175): this is a
        // `workflow.yml` open + YAML parse, and `tasks_lock` is a process-global
        // mutex serializing every group's board write, so the read does not
        // belong inside it.
        //
        // Skipped outright for a write that cannot move any count —
        // `wip_may_change` is the predicate, and it is pure and pinned rather
        // than inlined here, because "a note-only write does not read the
        // workflow file" is a cost claim this PR makes out loud. That is the
        // hot path (a note append, a `pr` ref), and it stays exactly as
        // expensive as it was before this feature existed.
        let board = if wip_may_change(id.is_none(), &patch) {
            self.board_policy(group)
        } else {
            workflow::BoardPolicy::default()
        };

        let guard = self.tasks_lock.lock_safe();
        let mut tasks = self.tasks(group);
        // ---- WIP limits (#1175): the counts on the board this write STARTED
        // from — taken here, above the `idx` resolution, because that is where a
        // NEW row is pushed, and a row this write is adding is not part of the
        // board it started from (rev-2 B4).
        //
        // Tallied below the push, `before` and `after` both counted the new row
        // in its born status, so they agreed and `wip_breaches` skipped the
        // status: a `queued:` cap could never fire on task creation, silently,
        // in either posture. It is the same class as the B1 defect it came in
        // with — one input from the pre-write board, another from a board
        // already half-mutated — and the insertion IS part of the write.
        //
        // Nothing here needs `idx` or `this_id`, so the hoist keeps one rule
        // rather than subtracting the new row back out in the caller's head,
        // which is the shape `wip_occupants` dropped its `skip` parameter to
        // avoid. The judgement itself still happens after the apply, against
        // the post-write board — see `wip_breaches`.
        let before_wip = wip_counts(&board, &tasks);
        let idx = match id {
            Some(id) => tasks
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(|| format!("unknown task: {id}"))?,
            None => {
                let title = patch
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .ok_or("a new task needs a title")?;
                // The level this row is being CREATED with picks its id prefix
                // (#1156) — already validated against `TASK_KINDS` above, and
                // absent (a plain row) mints `t-` exactly as it always has.
                // `kind` itself is applied further down by the generic patch
                // application, not here, so there is one place that writes it.
                let born_kind = patch.kind.as_deref().map(str::trim).filter(|k| !k.is_empty());
                tasks.push(Task {
                    id: next_task_id(born_kind, &tasks),
                    title: title.to_string(),
                    status: "queued".into(),
                    issue: None,
                    pr: None,
                    pr_base: None,
                    assignee: None,
                    session: None,
                    notes: vec![],
                    deps: vec![],
                    related: vec![],
                    parent: None,
                    kind: None,
                    // Born in the backlog with no grounding (#1272/#1273); both
                    // are applied below by the generic patch application, so a
                    // create-with-sprint is one code path with an update.
                    sprint: None,
                    links: vec![],
                    demo_path: None,
                    cleared_ms: None,
                    // Born with no description (#3261); applied below by the
                    // generic patch application, so a create-with-description
                    // is one code path with an update.
                    description: None,
                    updated_ms: 0,
                });
                tasks.len() - 1
            }
        };
        let this_id = tasks[idx].id.clone();
        // ---- the stale-snapshot guard (#1349), FIRST among the checks that
        // read this row, and before any of them can waste work on a write that
        // is about to be refused. The board this write is judged against is the
        // one under `tasks_lock`, so a token that matches here cannot go stale
        // before `write_tasks` at the bottom.
        //
        // The failure it closes: the human board paints a row's links, an agent
        // adds one through MCP, and the human clicks ✕ on entry 0. Composed from
        // the RENDERED array, that click sends a two-element list with no trace
        // of the agent's third link — a whole-array replace that silently
        // discards a write nobody has seen. It is also what makes the board's
        // remove-BY-INDEX sound: an index only names what the human clicked
        // while the array it was read from is still the array being written.
        if let Some(expected) = patch.expect_link_etag.as_deref() {
            let actual = link_etag(&tasks[idx]);
            if expected != actual {
                return Err(format!(
                    "{STALE_LINK_ETAG_PREFIX}: {this_id}'s deps/related/links changed since you \
                     read them (you sent link_etag {expected}, the board has {actual}). Nothing \
                     was written — re-read the task and re-apply your edit to the current list."
                ));
            }
        }
        // Read before any field is applied, because the demo-gate hook at the
        // bottom keys on the TRANSITION rather than on the resulting status
        // (#1151). A row created by this very call reads `queued` here — which is
        // the right answer: creating a task straight into `prototype` IS an entry
        // into the gate, and must raise the item a later flip into it would.
        let prev_status = tasks[idx].status.clone();
        // ---- links (#582): normalize + existence-check against the board,
        // then reject a write that would close a dependency cycle.
        let deps = patch.deps.map(|v| normalize_links(v, &this_id, &tasks, "deps")).transpose()?;
        let related = patch.related.map(|v| normalize_links(v, &this_id, &tasks, "related")).transpose()?;
        // ---- grounding links (#1273): shape + caps only, plus the misuse
        // guard that refuses a target naming a live board task. Validated in
        // the same pre-write phase as the #582 arrays above, so a refusal here
        // leaves the board exactly as it was.
        let links = patch.links.map(|v| normalize_task_links(v, &tasks, "links")).transpose()?;
        if let Some(new_deps) = deps.as_ref() {
            let mut edges: HashMap<String, Vec<String>> =
                tasks.iter().map(|t| (t.id.clone(), t.deps.clone())).collect();
            edges.insert(this_id.clone(), new_deps.clone());
            if let Some(cycle) = find_dep_cycle(&this_id, &edges) {
                return Err(format!("deps: dependency cycle {}", cycle.join(" → ")));
            }
        }
        // ---- hierarchy (#958): the link contract above, applied to
        // containment. Same placement and same reason — every check reads the
        // board BEFORE the mutable borrow below, so a refusal leaves the board
        // exactly as it was. `Some(None)` is the explicit clear; the outer
        // `None` means the patch never mentioned `parent` at all.
        let parent: Option<Option<String>> = match patch.parent.as_deref().map(str::trim) {
            None => None,
            Some("") => Some(None),
            Some(p) => {
                if p == this_id {
                    return Err(format!("parent: a task cannot contain itself ({this_id})"));
                }
                if !tasks.iter().any(|t| t.id == p) {
                    return Err(format!("parent: unknown task: {p}"));
                }
                let mut parent_of: HashMap<&str, &str> = tasks
                    .iter()
                    .filter_map(|t| t.parent.as_deref().map(|par| (t.id.as_str(), par)))
                    .collect();
                parent_of.insert(&this_id, p);
                // Reparenting a row under its OWN DESCENDANT is the cycle case,
                // and it is the one an agent actually writes by accident.
                let chain = find_parent_cycle(&this_id, &parent_of)
                    .map_err(|cycle| format!("parent: hierarchy cycle {}", cycle.join(" → ")))?;
                // The cap is on the DEEPEST resulting row, not on the mover:
                // its new chain, plus whatever it carries below it. `- 1`
                // because the mover is counted by both.
                let deepest = chain.len() + subtree_height(&this_id, &tasks) - 1;
                if deepest > MAX_TASK_DEPTH {
                    return Err(format!(
                        "parent: hierarchy depth cap is {MAX_TASK_DEPTH} — putting {this_id} under {p} \
                         would make its deepest row {deepest} levels deep"
                    ));
                }
                Some(Some(p.to_string()))
            }
        };
        // A link to your own container is a mistake, and this refuses the write
        // that MAKES one — scoped, deliberately, to the fields this call is
        // actually setting (rev-611 NB2).
        //
        // The wider reading (check both link arrays whenever any of the three
        // moves) refused writes that had not created the problem and named a
        // field the caller never touched. It has a reachable trigger that is not
        // a hand-edit: a row may legitimately dep on its GRANDparent, and
        // `promote_orphans` turns that grandparent into its parent when the
        // middle row is deleted. From then on the wider check refused even a
        // `related`-only patch, citing `deps`.
        //
        // Promotion is deliberately NOT made to strip that link instead. A
        // delete of one row would then change a DIFFERENT row's readiness while
        // its actual blocker is still alive and unfinished — silently unblocking
        // work, which is the failure direction #582 exists to prevent, and a far
        // bigger claim than the overlap is worth. `strip_deleted_links` unblocks
        // only by removing links to rows that are GONE. So the residual state
        // (container also named in `deps`) is tolerated on read like every other
        // hierarchy oddity, and only a write that re-asserts it is refused.
        let effective_parent = match parent.as_ref() {
            Some(p) => p.as_deref(),
            None => tasks[idx].parent.as_deref(),
        };
        if let Some(p) = effective_parent {
            // On a `parent` write, both arrays are in scope: the write is what
            // moves the container under an existing link. On a link write, only
            // the array being written is.
            let writing_parent = patch.parent.is_some();
            for (field, links) in [
                ("deps", if writing_parent { Some(deps.as_ref().unwrap_or(&tasks[idx].deps)) } else { deps.as_ref() }),
                ("related", if writing_parent { Some(related.as_ref().unwrap_or(&tasks[idx].related)) } else { related.as_ref() }),
            ] {
                let Some(links) = links else { continue };
                if links.iter().any(|id| id.as_str() == p) {
                    return Err(format!(
                        "parent: {p} is this task's container — it cannot also be a {field} link"
                    ));
                }
            }
        }
        // ---- the strict Agile ladder (#1156). Same placement and same reason
        // as everything above it: read-only against the board, so a refusal
        // leaves it exactly as it was.
        //
        // TRIGGERED BY THE WRITE THAT ASSERTS THE SHAPE, never by the row's
        // mere existence. A patch touching neither `kind` nor `parent` is not
        // judged at all, which is the whole compatibility story: every
        // pre-#1156 board holds shapes this ladder refuses (a top-level
        // `feature` and its slices was the DOMINANT one — #958 §2 said so), and
        // those rows must stay editable for status, notes, assignee, deps and
        // everything else forever. The narrower rule also matches the one this
        // method already applies to the container/link overlap directly above:
        // a residual shape is tolerated, and only a write that RE-ASSERTS it is
        // refused.
        if patch.kind.is_some() || patch.parent.is_some() {
            let effective_kind: Option<&str> = match patch.kind.as_deref().map(str::trim) {
                Some("") => None,
                Some(k) => Some(k),
                None => tasks[idx].kind.as_deref(),
            };
            // Outer `None` = this row's container names nothing on the board;
            // inner `None` = it exists and carries no level. See
            // `check_ladder`.
            let parent_kind: Option<Option<&str>> = effective_parent
                .and_then(|p| tasks.iter().find(|t| t.id == p))
                .map(|t| t.kind.as_deref());
            check_ladder(&this_id, effective_kind, effective_parent, parent_kind)
                .map_err(|e| format!("hierarchy: {e}"))?;
            // BOTH DIRECTIONS (#1156 AC2). The check above judges this row's
            // own link; the rows INSIDE it are judged against its NEW level,
            // which nothing else on this path can see. Only a `kind` write can
            // invalidate a child — a child's rule reads its container's LEVEL,
            // never where that container itself sits — so a pure reparent skips
            // this walk rather than re-judging children it cannot have moved.
            if patch.kind.is_some() {
                let becoming = match effective_kind {
                    Some(k) => format!("cannot be {}", a_level(k)),
                    None => "cannot have its level cleared".to_string(),
                };
                for child in tasks.iter().filter(|t| t.parent.as_deref() == Some(this_id.as_str())) {
                    check_ladder(
                        &child.id,
                        child.kind.as_deref(),
                        Some(&this_id),
                        Some(effective_kind),
                    )
                    .map_err(|e| format!("hierarchy: {this_id} {becoming} — {e}"))?;
                }
            }
        }
        // ---- claim guards (#582). Read the row and the board BEFORE the
        // mutable borrow below; a failed guard returns without writing.
        let claimant = patch
            .assignee
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(actor)
            .to_string();
        if patch.claim {
            let current = &tasks[idx];
            // Re-claiming a task this same agent already holds is an idempotent
            // no-op, not a status-guard failure: the retry this has to survive
            // is "did my claim land before the compact?", and answering that
            // with an error would push the orchestrator toward the plain
            // assignee write this whole guard exists to replace.
            let already_mine = current.assignee.as_deref().map(str::trim) == Some(claimant.as_str())
                && current.status == "in-progress";
            if !already_mine {
                // Holder first, status second, deliberately. A task another
                // agent holds is ALSO past `queued`, so checking status first
                // answered the double-assign case — the one this guard exists
                // for — with "status is in-progress", which doesn't tell the
                // caller who has it. Refuse on the more specific fact.
                if let Some(held) = current.assignee.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                    if held != claimant {
                        return Err(format!("cannot claim {this_id}: already assigned to {held}"));
                    }
                }
                if current.status != "queued" {
                    return Err(format!(
                        "cannot claim {this_id}: status is {} — only a queued task can be claimed",
                        current.status
                    ));
                }
                // Guard against the deps this write LEAVES on the task, not the
                // ones it had before — claiming and re-pointing deps in one call
                // must be judged on the result.
                let probe = Task {
                    deps: deps.clone().unwrap_or_else(|| current.deps.clone()),
                    ..current.clone()
                };
                let unmet = unmet_deps(&probe, &tasks);
                if !unmet.is_empty() {
                    return Err(format!("cannot claim {this_id}: unmet deps {}", unmet.join(", ")));
                }
            }
        }
        let claim = patch.claim;
        let task = &mut tasks[idx];
        if let Some(t) = patch.title {
            let t = t.trim();
            if !t.is_empty() {
                task.title = t.to_string();
            }
        }
        if let Some(s) = patch.status {
            task.status = s;
        }
        if patch.issue.is_some() {
            task.issue = patch.issue.filter(|s| !s.trim().is_empty());
        }
        if patch.pr.is_some() {
            task.pr = patch.pr.filter(|s| !s.trim().is_empty());
        }
        if patch.pr_base.is_some() {
            task.pr_base = patch.pr_base.filter(|s| !s.trim().is_empty());
        }
        if patch.demo_path.is_some() {
            task.demo_path = patch.demo_path.filter(|s| !s.trim().is_empty());
        }
        if patch.description.is_some() {
            // TRIMMED, like the check above (#3261 review round 1). Both halves
            // read the same value or the field has two policies: the editor
            // trims before it sends, MCP does not, and a trailing "\n" was
            // refused from one caller and silently accepted from the other.
            // Trailing whitespace is not content, and an all-whitespace value
            // was already the clear.
            task.description = patch.description.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
        if patch.assignee.is_some() {
            task.assignee = patch.assignee.filter(|s| !s.trim().is_empty());
        }
        if patch.session.is_some() {
            task.session = patch.session.filter(|s| !s.trim().is_empty());
        }
        if let Some(text) = patch.note {
            let text = text.trim().to_string();
            if !text.is_empty() {
                task.notes.push(TaskNote { ts_ms: now_ms(), author: actor.to_string(), text });
                task.notes = cap_task_notes(std::mem::take(&mut task.notes), MAX_TASK_NOTES);
            }
        }
        if let Some(d) = deps {
            task.deps = d;
        }
        if let Some(r) = related {
            task.related = r;
        }
        // Already validated (and already trimmed, since a container id is
        // looked up by exact match rather than displayed).
        if let Some(p) = parent {
            task.parent = p;
        }
        if patch.kind.is_some() {
            task.kind = patch.kind.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        }
        // Grounding links REPLACE, like `deps`/`related` above — one rule for
        // every array on this patch (#1273).
        if let Some(l) = links {
            task.links = l;
        }
        // Sprint (#1272): 0 is the clear. Anything else is already known to be
        // >= 1 from the TYPE — `TaskPatch::sprint` is `Option<u32>`, so a
        // negative or fractional value was refused at the wire before it could
        // reach a patch (see the note beside the status/kind checks above;
        // there is deliberately no sprint check there). This `filter` is the
        // one place that has to know 0 is special, and it is written as a
        // filter rather than a branch so the clear and the set stay one
        // expression, the way `kind` above does it.
        if patch.sprint.is_some() {
            task.sprint = patch.sprint.filter(|n| *n != 0);
        }
        // #1152. Applied after `status` above, deliberately: a patch that
        // reopens a row and clears its archive stamp in one call must end with
        // the stamp gone, whatever order the caller wrote the two arguments in.
        // A stamp on a row that is NOT `done` is inert rather than illegal —
        // the board honours it only while the row is done — so there is nothing
        // to validate here, and the read-time rule is what keeps a reopened
        // task visible without a repair pass.
        if let Some(cleared) = patch.cleared {
            task.cleared_ms = if cleared { Some(now_ms()) } else { None };
        }
        // Last, so the claim's own two fields are what the guards above
        // approved — never a leftover from the generic patch application.
        if claim {
            task.assignee = Some(claimant);
            task.status = "in-progress".into();
        }
        task.updated_ms = now_ms();
        let snapshot = task.clone();
        // ---- WIP limits (#1175), judged HERE: `tasks` is now the board this
        // write produces, and `before_wip` is what it was. Nothing has been
        // persisted yet — `write_tasks` is the next line — so a refusal below
        // still leaves the board exactly as it was, which is the contract
        // every other refusal in this method keeps.
        //
        // AFTER the apply rather than before it (rev-1 B1) because the
        // question is about the resulting board and not about the patch: a
        // `parent` write changes which rows are leaves, so no reading of the
        // patch alone can say what the counts become.
        let breaches = wip_breaches(&board, &before_wip, &tasks, &this_id);
        if !breaches.is_empty() && board.enforce && origin == WriteOrigin::Agent {
            // Refuse only an AGENT's write, and only under an explicit
            // `enforce: true`. Warn-and-land is the default posture, and the
            // human's own board edit is never refused under either setting —
            // see `upsert_task_by_human`. More than one cap can go over on a
            // single write (a reparent that moves a row into one status and
            // frees a container into another), so the refusal names them all
            // rather than the first: the caller has to fix every one.
            return Err(breaches.iter().map(|b| b.refusal(&this_id)).collect::<Vec<_>>().join(" "));
        }
        self.write_tasks(group, &tasks)?;
        // A claim is audited under its own action so the durable record shows
        // WHY the assignee moved — a guarded grab, not an ordinary field write.
        let action = if claim { "task-claim" } else { "task-upsert" };
        self.audit(group, actor, action, serde_json::to_value(&snapshot).unwrap());
        // The demo-gate lifecycle hook (#1151), and the ONE place every status
        // transition passes through: `proceed_task`, `request_changes`, the board
        // overlay and every MCP `upsert_task` all funnel here, so hanging the
        // needs-you mapping off this call is what makes it impossible to move a
        // task into or out of the gate without the human's queue following.
        //
        // Still under `tasks_lock`, deliberately — see `needs_you_lock`'s doc.
        self.sync_demo_item(group, &snapshot, &prev_status);
        // A crossing that was allowed to land is audited under its own action,
        // so the durable record shows the board went over a declared cap and
        // WHICH cap — a fact the `task-upsert` entry above cannot carry,
        // because it records the row and not the board around it. Only ever
        // written for a landed crossing: a refusal returned above, before any
        // write, and an audit entry for a write that did not happen would be
        // the log claiming something the board never did.
        for b in &breaches {
            self.audit(
                group,
                actor,
                "task-wip-crossed",
                json!({
                    "task": this_id,
                    "status": b.status,
                    "limit": b.limit,
                    "count": b.count,
                    "enforce": board.enforce,
                    "origin": match origin {
                        WriteOrigin::Agent => "agent",
                        WriteOrigin::Human => "human",
                    },
                }),
            );
        }
        drop(guard);
        // Outside the tasks lock: notify is best-effort and can block on
        // delivery, the rule every other board notice already follows.
        for b in &breaches {
            self.notify_wip_crossing(group, origin, &this_id, b);
        }
        Ok(snapshot)
    }

    /// Tell the orchestrator its board just went over a declared WIP cap
    /// (#1175). The warn half of the feature: the write has already landed, so
    /// this is the only thing that makes the crossing visible to the agent
    /// whose queue discipline it is.
    ///
    /// Says who crossed it, because the answer changes what the orchestrator
    /// should do: its own crossing is its own to unwind, while the human's is a
    /// board it should re-read rather than argue with.
    fn notify_wip_crossing(
        &self,
        group: &GroupId,
        origin: WriteOrigin,
        task_id: &str,
        b: &WipBreach,
    ) {
        // "after writing", not "moved in": since the guard judges the whole
        // post-write board (rev-1 B1), the status that went over is not always
        // the one this row moved into — a reparent frees a container into a
        // status the written row never touched — and a notice that claimed
        // otherwise would send the reader looking in the wrong place.
        let who = match origin {
            WriteOrigin::Agent => format!("after writing {task_id}"),
            WriteOrigin::Human => format!("after the human's board edit to {task_id}"),
        };
        let _ = self.deliver_to_orchestrator(
            group,
            &format!(
                "[orrerix] WIP limit crossed: {} now holds {} of a declared {} ({who}). Finish or \
                 re-status one before starting more work. Call list_tasks to see the board.",
                b.status, b.count, b.limit
            ),
            brand::AUDIT_ACTOR,
        );
    }

    pub fn delete_task(&self, group: &GroupId, actor: &str, id: &str) -> Result<(), String> {
        let _guard = self.tasks_lock.lock_safe();
        // Partitioned rather than retained, because promotion needs the removed
        // row's OWN `parent` to find its children's next container. Splitting
        // (not `position` + `remove`) keeps the historic "every row with this id
        // goes" semantics of the `retain` this replaced: ids are minted unique,
        // so a duplicate can only come from a hand-edited `tasks.json`, and
        // leaving one of a pair behind after reporting success is not an
        // improvement on removing both.
        let (removed, mut tasks): (Vec<Task>, Vec<Task>) =
            self.tasks(group).into_iter().partition(|t| t.id == id);
        if removed.is_empty() {
            return Err(format!("unknown task: {id}"));
        }
        // Same locked write (#582): a deleted task's id must not survive on
        // anyone's links, or it would block its dependent forever.
        let relinked = strip_deleted_links(&mut tasks, &HashSet::from([id]));
        // ...nor on anyone's `parent` (#958) — its children are promoted rather
        // than orphaned or cascaded away.
        let reparented = promote_orphans(&mut tasks, &removed);
        self.write_tasks(group, &tasks)?;
        self.audit(
            group,
            actor,
            "task-delete",
            json!({ "id": id, "relinked": relinked, "reparented": reparented }),
        );
        Ok(())
    }

    /// Delete every task in the terminal `done` status in a single board write,
    /// returning the ids removed (empty if none were done). The board's "delete
    /// all done" action routes through here so the batch surfaces to the
    /// orchestrator as ONE board-change notice, not one per task (#120) — the
    /// coalesced notice is emitted here (best-effort), so callers must not fan
    /// out per-task notices. A no-op (nothing done) writes nothing and notifies
    /// nothing.
    pub fn delete_done_tasks(&self, group: &GroupId, actor: &str) -> Result<Vec<String>, String> {
        let removed = {
            let _guard = self.tasks_lock.lock_safe();
            // Split rather than filtered-then-retained: promotion reads the
            // removed rows' own `parent` pointers to find each survivor's
            // nearest surviving ancestor, and `partition` is stable, so both
            // halves keep the board's priority order.
            let (removed_rows, mut tasks): (Vec<Task>, Vec<Task>) =
                self.tasks(group).into_iter().partition(|t| t.status == "done");
            let removed: Vec<String> = removed_rows.iter().map(|t| t.id.clone()).collect();
            if removed.is_empty() {
                return Ok(removed);
            }
            let gone: HashSet<&str> = removed.iter().map(String::as_str).collect();
            let relinked = strip_deleted_links(&mut tasks, &gone);
            let reparented = promote_orphans(&mut tasks, &removed_rows);
            self.write_tasks(group, &tasks)?;
            self.audit(
                group,
                actor,
                "task-delete-done",
                json!({ "ids": removed, "relinked": relinked, "reparented": reparented }),
            );
            removed
        };
        // Outside the tasks lock: notify is best-effort and can block on delivery.
        let n = removed.len();
        self.notify_board_edit(
            group,
            &format!("deleted {n} done task{}", if n == 1 { "" } else { "s" }),
        );
        Ok(removed)
    }

    /// Archive every `done` row out of the human's board view in a single
    /// write, returning the ids stamped (empty if there was nothing to do)
    /// — #1152's "clear completed items", and the NON-destructive twin of
    /// `delete_done_tasks` above.
    ///
    /// Three properties, each load-bearing:
    ///
    /// - **Nothing is deleted.** Every row stays in `tasks.json` with its
    ///   notes, links and container intact; all that changes is a `cleared_ms`
    ///   stamp the human's board reads as "out of my way". `restore_cleared_tasks`
    ///   below undoes it, and the audit entry records the batch either way.
    /// - **`updated_ms` is deliberately NOT touched.** That field is what
    ///   `filter_done_rows` picks the newest `LIST_TASKS_DONE_CAP` `done` rows
    ///   by, so stamping 250 rows with a fresh `updated_ms` would silently
    ///   rewrite which twenty the orchestrator sees on its next `list_tasks` —
    ///   a human view action reaching into an agent's read. Clearing composes
    ///   with that cap by leaving its input alone.
    /// - **No board-change notice.** `notify_board_edit` exists to tell the
    ///   orchestrator its queue moved, and this moves nothing: no status, no
    ///   priority, no link, and nothing `TaskSummary` even carries. It is the
    ///   `reorder_tasks` precedent (a board write the orchestrator is
    ///   deliberately not interrupted for), not the `delete_done_tasks` one,
    ///   and on a 250-row batch the alternative is a prompt about a view
    ///   preference. The audit log is where it is recorded.
    pub fn clear_done_tasks(&self, group: &GroupId, actor: &str) -> Result<Vec<String>, String> {
        let _guard = self.tasks_lock.lock_safe();
        let mut tasks = self.tasks(group);
        let now = now_ms();
        let mut cleared: Vec<String> = Vec::new();
        for t in tasks.iter_mut() {
            // Already-cleared rows are skipped rather than re-stamped: a second
            // click must not rewrite the archive date of rows it isn't
            // archiving, and the returned list is then what actually changed.
            if t.status == "done" && t.cleared_ms.is_none() {
                t.cleared_ms = Some(now);
                cleared.push(t.id.clone());
            }
        }
        if cleared.is_empty() {
            return Ok(cleared);
        }
        self.write_tasks(group, &tasks)?;
        self.audit(group, actor, "task-clear-done", json!({ "ids": cleared }));
        Ok(cleared)
    }

    /// Un-archive a specific set of rows by id in a single board write (#1152),
    /// returning the ids actually restored. The counterpart to
    /// `clear_done_tasks`, backing both the board's per-row ↩ and its bulk
    /// "restore all". Ids that name no row, or a row carrying no stamp, are
    /// skipped rather than errored — the board can change under the human's
    /// click — and the returned list is what actually moved. Like the clear, it
    /// leaves `updated_ms` alone and raises no board-change notice.
    pub fn restore_cleared_tasks(
        &self,
        group: &GroupId,
        actor: &str,
        ids: &[String],
    ) -> Result<Vec<String>, String> {
        let _guard = self.tasks_lock.lock_safe();
        let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut tasks = self.tasks(group);
        let mut restored: Vec<String> = Vec::new();
        for t in tasks.iter_mut() {
            if wanted.contains(t.id.as_str()) && t.cleared_ms.is_some() {
                t.cleared_ms = None;
                restored.push(t.id.clone());
            }
        }
        if restored.is_empty() {
            return Ok(restored);
        }
        self.write_tasks(group, &tasks)?;
        self.audit(group, actor, "task-restore-cleared", json!({ "ids": restored }));
        Ok(restored)
    }

    /// Delete a specific set of tasks by id in a single board write, returning
    /// the ids actually removed (a subset of `ids`, in board order). Backs the
    /// board's multi-select "delete selected" action and mirrors
    /// `delete_done_tasks`: the whole batch surfaces to the orchestrator as ONE
    /// board-change notice (#120), emitted here (best-effort), so callers must
    /// not fan out per-task notices. Ids not on the board are skipped, not
    /// errored — the board can change under the human's selection (the
    /// orchestrator or a batch may have removed a row since they clicked) — and
    /// the skipped ids are recorded in the audit entry. An empty selection, or
    /// one matching nothing, writes nothing and notifies nothing.
    pub fn delete_tasks(&self, group: &GroupId, actor: &str, ids: &[String]) -> Result<Vec<String>, String> {
        let removed = {
            let _guard = self.tasks_lock.lock_safe();
            let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
            // Split, not filtered-then-retained (#958): a batch can remove a
            // parent AND its grandparent, so promotion has to climb the removed
            // rows' own `parent` chain, and it needs those rows to do it.
            // `partition` is stable, so both halves keep board order.
            let (removed_rows, mut tasks): (Vec<Task>, Vec<Task>) =
                self.tasks(group).into_iter().partition(|t| wanted.contains(t.id.as_str()));
            let removed: Vec<String> = removed_rows.iter().map(|t| t.id.clone()).collect();
            if removed.is_empty() {
                return Ok(removed);
            }
            // Ids the human selected that no longer name a board row. Skipped,
            // not fatal — but audited, so the divergence is traceable.
            let present: HashSet<&str> = removed.iter().map(String::as_str).collect();
            let skipped: Vec<&str> = ids.iter().map(String::as_str).filter(|id| !present.contains(id)).collect();
            // Strip by what was actually removed, not by what was asked for:
            // an id that named no row can still name a hand-edited dangling
            // link, and that link is not this delete's business (#582).
            let relinked = strip_deleted_links(&mut tasks, &present);
            let reparented = promote_orphans(&mut tasks, &removed_rows);
            self.write_tasks(group, &tasks)?;
            self.audit(
                group,
                actor,
                "task-delete-selected",
                json!({ "ids": removed, "skipped": skipped, "relinked": relinked, "reparented": reparented }),
            );
            removed
        };
        // Outside the tasks lock: notify is best-effort and can block on delivery.
        let n = removed.len();
        self.notify_board_edit(
            group,
            &format!("deleted {n} selected task{}", if n == 1 { "" } else { "s" }),
        );
        Ok(removed)
    }

    /// Reorder by explicit id list (board order = priority). Ids not
    /// mentioned keep their relative order after the mentioned ones.
    pub fn reorder_tasks(&self, group: &GroupId, actor: &str, ids: &[String]) -> Result<(), String> {
        let _guard = self.tasks_lock.lock_safe();
        let mut tasks = self.tasks(group);
        let mut ordered: Vec<Task> = Vec::with_capacity(tasks.len());
        for id in ids {
            if let Some(pos) = tasks.iter().position(|t| &t.id == id) {
                ordered.push(tasks.remove(pos));
            }
        }
        ordered.append(&mut tasks);
        self.write_tasks(group, &ordered)?;
        self.audit(group, actor, "task-reorder", json!({ "order": ids }));
        Ok(())
    }

    /// Tell the orchestrator the human touched the board (best-effort; the
    /// board itself is the source of truth via list_tasks).
    pub(in crate::orchestration) fn notify_board_edit(&self, group: &GroupId, summary: &str) {
        let _ = self.deliver_to_orchestrator(
            group,
            &format!("[orrerix] the human updated the task board: {summary}. Call list_tasks to sync."),
            "human",
        );
    }

    /// This group's `board:` policy — the per-status WIP caps and the enforce
    /// posture as declared, or **no caps at all** when the block is absent, the
    /// file will not parse, or the workflow is not in force for this group
    /// (#1175).
    ///
    /// One reader for the whole block, the reason `merge_queue_policy` gives:
    /// the write seam and the board's own count display must not come to
    /// different conclusions about what this repo declared.
    ///
    /// **An unreadable or unparseable file resolves to no caps, and that is
    /// deliberate.** It is fail-open, which is the wrong direction for a
    /// security check and the right one here: a WIP limit paces work, it does
    /// not guard anything (the human merge gate is not reachable from this
    /// block at all — see `workflow::BoardPolicy`), and a file caught mid-save
    /// already makes the whole workflow — gates included — unenforceable down
    /// the loud `workflow-invalid` path. Wedging every board write behind a
    /// half-written YAML file would be a far larger claim than a pacing
    /// discipline earns. Same posture, same reasoning, as
    /// [`Self::merge_queue_policy`].
    fn board_policy(&self, group: &GroupId) -> workflow::BoardPolicy {
        let Some(g) = self.group(group) else { return workflow::BoardPolicy::default() };
        if !g.guardrails.advanced_orchestrator {
            return workflow::BoardPolicy::default();
        }
        match load_active_workflow(&g.repo, &g.guardrails) {
            Ok(Some(wf)) => wf.board,
            _ => workflow::BoardPolicy::default(),
        }
    }

}
