//! Publication against an in-memory NotebookLM with limits, soft deletion and failures.
use super::*;
use crate::model::{Conversation, Message, Role};
use crate::nblm::{Note, NoteWrite, Notebook, SourceState, WriteEvent};
use crate::probe;

const ACCOUNT: &str = "123456789012345678901";

#[derive(Default, Clone)]
struct Book {
    title: String,
    notes: Vec<(String, Option<(String, String)>)>,
    sources: Vec<(String, String, String)>,
}

#[derive(Default)]
struct Fake {
    books: std::collections::BTreeMap<String, Book>,
    next: usize,
    note_limit: usize,
    source_limit: usize,
    /// Soft-deleted rows keep occupying a slot.
    tombstones_count: bool,
    /// Remaining mutations before the connection "drops" (the last one still happens).
    fail_after: Option<usize>,
    /// The failing request never reaches the server.
    lose_request: bool,
    offline: bool,
    corrupt_sources: bool,
    mutations: usize,
    /// Sources are reported as still being ingested.
    ingesting: bool,
    /// Notes are all created before any is filled, and the connection drops then.
    crash_after_creating: bool,
    /// Checks at every note creation that an import could write to this archive.
    import_root: Option<std::path::PathBuf>,
    source_reads: usize,
    /// `AppendSource` is refused, or the connection drops right after it applied.
    refuse_appends: bool,
    drop_after_append: bool,
    appends: usize,
}

impl Fake {
    fn new(note_limit: usize, source_limit: usize) -> Self {
        let mut fake = Self {
            note_limit,
            source_limit,
            ..Self::default()
        };
        fake.books.insert(
            "nb".into(),
            Book {
                title: "Archive".into(),
                ..Book::default()
            },
        );
        fake
    }
    fn id(&mut self, kind: &str) -> String {
        self.next += 1;
        format!("{kind}{}", self.next)
    }
    fn book(&mut self, id: &str) -> Result<&mut Book> {
        if self.offline {
            return Err("offline".into());
        }
        Ok(self.books.get_mut(id).ok_or("no notebook")?)
    }
    fn sending(&mut self) -> Result<()> {
        if self.lose_request && self.fail_after == Some(0) {
            self.offline = true;
            return Err("request lost".into());
        }
        Ok(())
    }
    fn done(&mut self) -> Result<()> {
        self.mutations += 1;
        if let Some(left) = self.fail_after {
            if left == 0 {
                self.offline = true;
                return Err("connection dropped".into());
            }
            self.fail_after = Some(left - 1);
        }
        Ok(())
    }
    fn contents(&self, nb: &str) -> Vec<String> {
        self.books[nb]
            .notes
            .iter()
            .filter_map(|n| n.1.as_ref().map(|c| c.1.clone()))
            .collect()
    }
    fn everything(&self) -> String {
        self.books
            .values()
            .flat_map(|b| {
                b.notes
                    .iter()
                    .filter_map(|n| n.1.as_ref().map(|c| c.1.clone()))
                    .chain(b.sources.iter().map(|s| s.2.clone()))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Remote for Fake {
    fn notes(&mut self, nb: &str) -> Result<Inventory> {
        let mut out = Inventory::default();
        for (id, body) in &self.book(nb)?.notes {
            match body {
                Some((title, content)) => out.live.push(Note {
                    id: id.clone(),
                    title: title.clone(),
                    content: content.clone(),
                }),
                None => out.deleted.push(id.clone()),
            }
        }
        Ok(out)
    }
    fn write_notes(
        &mut self,
        nb: &str,
        writes: &[NoteWrite],
        on_event: &mut dyn FnMut(usize, WriteEvent) -> Result<()>,
    ) -> Result<()> {
        let mut ids = Vec::new();
        for (i, write) in writes.iter().enumerate() {
            let id = match &write.id {
                Some(id) => id.clone(),
                None => {
                    let id = self.create_note(nb)?;
                    // A crash also loses the ids: nothing is recorded.
                    if !self.crash_after_creating {
                        on_event(i, WriteEvent::Created(id.clone()))?;
                    }
                    id
                }
            };
            ids.push(id);
        }
        if std::mem::take(&mut self.crash_after_creating) {
            return Err("connection dropped".into());
        }
        for (i, (write, id)) in writes.iter().zip(ids).enumerate() {
            self.update_note(nb, &id, &write.title, &write.content)?;
            on_event(i, WriteEvent::Saved)?;
        }
        Ok(())
    }
    fn create_note(&mut self, nb: &str) -> Result<String> {
        if let Some(root) = &self.import_root {
            Store::open(root)?;
        }
        self.sending()?;
        let id = self.id("n");
        let (limit, tombstones) = (self.note_limit, self.tombstones_count);
        let book = self.book(nb)?;
        if book
            .notes
            .iter()
            .filter(|n| tombstones || n.1.is_some())
            .count()
            >= limit
        {
            return Err("note limit".into());
        }
        book.notes
            .push((id.clone(), Some(("New Note".into(), String::new()))));
        self.done()?;
        Ok(id)
    }
    fn update_note(&mut self, nb: &str, id: &str, title: &str, content: &str) -> Result<()> {
        self.sending()?;
        let note = self.book(nb)?.notes.iter_mut().find(|n| n.0 == id);
        note.ok_or("no note")?.1 = Some((title.into(), content.into()));
        self.done()
    }
    fn delete_notes(&mut self, nb: &str, ids: &[String]) -> Result<()> {
        self.sending()?;
        for note in &mut self.book(nb)?.notes {
            if ids.contains(&note.0) {
                note.1 = None;
            }
        }
        self.done()
    }
    fn notebook(&mut self, nb: &str) -> Result<Notebook> {
        let ingesting = self.ingesting;
        let book = self.book(nb)?;
        Ok(Notebook {
            title: book.title.clone(),
            sources: book
                .sources
                .iter()
                .map(|s| (s.0.clone(), s.1.clone()))
                .collect(),
            states: book
                .sources
                .iter()
                .map(|s| {
                    let state = if ingesting {
                        SourceState::Processing
                    } else {
                        SourceState::Ready
                    };
                    (s.0.clone(), state)
                })
                .collect(),
        })
    }
    fn add_text(&mut self, nb: &str, title: &str, body: &str) -> Result<String> {
        self.sending()?;
        let id = self.id("s");
        let (limit, corrupt) = (self.source_limit, self.corrupt_sources);
        let book = self.book(nb)?;
        if book.sources.len() >= limit {
            return Err("source limit".into());
        }
        let stored = if corrupt {
            body.chars().take(body.chars().count() / 2).collect()
        } else {
            body.to_owned()
        };
        book.sources.push((id.clone(), title.into(), stored));
        self.done()?;
        Ok(id)
    }
    fn append_source(&mut self, nb: &str, source: &str, _: &str, body: &str) -> Result<()> {
        if self.refuse_appends {
            return Err("refused".into());
        }
        let book = self.book(nb)?;
        let found = book.sources.iter_mut().find(|s| s.0 == source);
        found.ok_or("no source")?.2 += &format!("\n{body}");
        self.appends += 1;
        if self.drop_after_append {
            self.offline = true;
            return Err("connection dropped".into());
        }
        self.done()
    }
    fn source_text(&mut self, nb: &str, source: &str) -> Result<String> {
        self.source_reads += 1;
        let found = self.book(nb)?.sources.iter().find(|s| s.0 == source);
        Ok(found.ok_or("no source")?.2.clone())
    }
    fn delete_source(&mut self, nb: &str, source: &str) -> Result<()> {
        self.sending()?;
        self.book(nb)?.sources.retain(|s| s.0 != source);
        self.done()
    }
    fn notebooks(&mut self) -> Result<Vec<(String, String)>> {
        Ok(self
            .books
            .iter()
            .map(|(id, b)| (id.clone(), b.title.clone()))
            .collect())
    }
    fn create_notebook(&mut self, title: &str) -> Result<String> {
        self.sending()?;
        let id = self.id("b");
        self.books.insert(
            id.clone(),
            Book {
                title: title.into(),
                ..Book::default()
            },
        );
        self.done()?;
        Ok(id)
    }
    fn delete_notebook(&mut self, nb: &str) -> Result<()> {
        self.books.remove(nb);
        self.done()
    }
}

struct Sandbox(std::path::PathBuf);
impl Sandbox {
    fn new(name: &str) -> (Self, Store) {
        let root = std::env::temp_dir().join(format!("nb-pub-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let store = Store::setup(&root).unwrap();
        (Self(root), store)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn chat(store: &mut Store, id: &str, texts: &[&str], at: i64) {
    let messages = texts
        .iter()
        .enumerate()
        .map(|(i, text)| Message {
            id: format!("{id}-{i}"),
            role: Role::User,
            at_ms: at + i as i64,
            model: None,
            effort: None,
            text: (*text).to_owned(),
        })
        .collect();
    store
        .save(&Conversation {
            service: "claude",
            account: "a".into(),
            id: id.into(),
            title: format!("Chat {id}"),
            messages,
        })
        .unwrap();
}

fn limits(notes: usize, sources: usize) -> Limits {
    Limits {
        notes,
        sources,
        note_units: 2_000,
        source_words: 100_000,
        batch: 2,
        recent_notes: usize::MAX,
    }
}

fn prove(store: &Store) {
    store
        .db
        .execute("INSERT INTO nb_probe VALUES(?,'freed','',0)", [ACCOUNT])
        .unwrap();
}

fn publish(store: &mut Store, fake: &mut Fake, limits: Limits) -> Result<Report> {
    run(store, fake, ACCOUNT, Some("nb"), limits)
}

#[test]
fn one_chat_one_note_then_skip_update_and_split() {
    let (_box, mut store) = Sandbox::new("basic");
    let mut fake = Fake::new(10, 5);
    chat(&mut store, "a", &["hello"], 1_000);
    chat(&mut store, "b", &["world"], 2_000);
    let first = publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    assert_eq!((first.created, first.updated, first.skipped), (2, 0, 0));

    let before = fake.mutations;
    let replay = publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    assert_eq!((replay.created, replay.updated, replay.skipped), (0, 0, 2));
    assert_eq!(fake.mutations, before, "a replay writes nothing");

    chat(&mut store, "a", &["hello", "again"], 1_000);
    let changed = publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    assert_eq!(
        (changed.created, changed.updated, changed.skipped),
        (0, 1, 1)
    );

    let long = "x".repeat(3_000);
    chat(&mut store, "b", &["world", &long], 2_000);
    publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    assert!(
        fake.books["nb"]
            .notes
            .iter()
            .any(|n| n.1.as_ref().is_some_and(|c| c.0 == "Chat b (Part 2)"))
    );
    assert!(
        fake.contents("nb")
            .iter()
            .all(|c| c.encode_utf16().count() <= 2_000)
    );
}

#[test]
fn an_undated_chat_is_merged_whole_even_when_its_parts_changed_at_different_times() {
    let (_box, mut store) = Sandbox::new("undated");
    let mut fake = Fake::new(3, 5);
    let long = "x".repeat(1_500);
    chat(&mut store, "long", &[&long, &long], 1_000);
    chat(&mut store, "b", &["bee"], 2_000);
    store
        .db
        .execute("UPDATE message SET at_ms=?", [i64::MIN])
        .unwrap();
    let mut small = limits(3, 5);
    // One note fits into a source, the two parts of "long" together do not.
    small.source_words = 45;
    publish(&mut store, &mut fake, small).unwrap();
    // As after an append: only the second part of "long" was written again, after "b".
    store
        .db
        .execute(
            "UPDATE nb_note SET updated_ms=CASE WHEN title='Chat b' THEN 2 WHEN part=1 THEN 1 ELSE 3 END",
            [],
        )
        .unwrap();

    prove(&store);
    chat(&mut store, "c", &["sea"], 3_000);
    publish(&mut store, &mut fake, small).unwrap();
    let source = &fake.books["nb"].sources[0].2;
    assert!(
        !source.contains("Chat long"),
        "a part was merged without the rest of its chat"
    );
    assert!(source.contains("Chat b"));
}

#[test]
fn memory_has_its_own_note() {
    let (_box, mut store) = Sandbox::new("memory");
    let mut fake = Fake::new(10, 5);
    crate::memory::sync_local(
        &mut store,
        "claude",
        "a",
        &[("memory", "likes Rust".into())],
    )
    .unwrap();
    publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    let note = fake.books["nb"].notes[0].1.clone().unwrap();
    assert_eq!(note.0, "NB Memory");
    assert!(note.1.contains("likes Rust"));
}

#[test]
fn full_notes_are_merged_verified_then_freed_and_chats_continue() {
    let (_box, mut store) = Sandbox::new("compact");
    let mut fake = Fake::new(3, 5);
    for (i, id) in ["a", "b", "c", "d"].iter().enumerate() {
        chat(
            &mut store,
            id,
            &[&format!("first-{id}")],
            1_000 * (i as i64 + 1),
        );
    }
    let mut small = limits(3, 5);
    // Room for about two notes per source.
    small.source_words = 90;

    // Without a proven probe nothing is deleted.
    let error = publish(&mut store, &mut fake, small)
        .unwrap_err()
        .to_string();
    assert!(error.contains("not proven"), "{error}");
    assert_eq!(fake.contents("nb").len(), 3);
    assert!(fake.books["nb"].sources.is_empty());

    prove(&store);
    let report = publish(&mut store, &mut fake, small).unwrap();
    assert_eq!(report.sources, 1);
    assert!(report.deleted >= 1);
    let source = fake.books["nb"].sources[0].2.clone();
    assert!(
        source.contains("first-a"),
        "the oldest chat is merged first"
    );
    assert!(!source.contains("first-d"));

    chat(&mut store, "a", &["first-a", "second-a"], 1_000);
    publish(&mut store, &mut fake, small).unwrap();
    let note = fake
        .contents("nb")
        .into_iter()
        .find(|c| c.contains("second-a"))
        .unwrap();
    assert!(note.contains("(Part 2)") && !note.contains("first-a"));
}

#[test]
fn a_source_that_does_not_read_back_keeps_every_note() {
    let (_box, mut store) = Sandbox::new("corrupt");
    let mut fake = Fake::new(2, 5);
    fake.corrupt_sources = true;
    prove(&store);
    for (i, id) in ["a", "b", "c"].iter().enumerate() {
        chat(
            &mut store,
            id,
            &[&format!("text-{id}")],
            1_000 * (i as i64 + 1),
        );
    }
    assert!(publish(&mut store, &mut fake, limits(2, 5)).is_err());
    assert_eq!(fake.contents("nb").len(), 2);
    assert!(
        fake.books["nb"].sources.is_empty(),
        "the bad copy is removed"
    );
}

#[test]
fn edits_made_in_notebooklm_are_not_overwritten() {
    let (_box, mut store) = Sandbox::new("conflict");
    let mut fake = Fake::new(10, 5);
    chat(&mut store, "a", &["one"], 1_000);
    publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    fake.books.get_mut("nb").unwrap().notes[0].1 = Some(("t".into(), "my own words".into()));
    chat(&mut store, "a", &["one", "two"], 1_000);
    let report = publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(fake.contents("nb"), ["my own words"]);
}

#[test]
fn full_notebook_rolls_over_and_keeps_the_old_one() {
    let (_box, mut store) = Sandbox::new("rollover");
    // The engine treats one source as full; the fake allows the summary parts.
    let mut fake = Fake::new(3, 20);
    prove(&store);
    crate::memory::sync_local(&mut store, "claude", "a", &[("memory", "remember".into())]).unwrap();
    for (i, id) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        chat(
            &mut store,
            id,
            &[&format!("text-{id}")],
            1_000 * (i as i64 + 1),
        );
    }
    let mut small = limits(3, 1);
    small.source_words = 45;
    let report = publish(&mut store, &mut fake, small).unwrap();
    assert!(report.rollovers >= 1);
    let new = fake
        .books
        .iter()
        .find(|b| b.1.title == "Summ of Archive")
        .unwrap();
    assert!(new.1.sources[0].1.starts_with("Summary 1"));
    assert!(fake.contents(new.0).iter().any(|c| c.contains("remember")));
    assert!(!fake.books["nb"].notes.is_empty(), "old notebook stays");
    let all = fake.everything();
    for id in ["a", "b", "c", "d", "e"] {
        assert!(all.contains(&format!("text-{id}")));
    }
}

/// Drop the connection at every possible mutation, before and after the server applies it,
/// then resume and check that nothing was lost, duplicated or left half-made.
fn crash_sweep(name: &str, engine: Limits, fake_sources: usize) {
    let setup = |run: String| {
        let (sandbox, mut store) = Sandbox::new(&run);
        prove(&store);
        crate::memory::sync_local(&mut store, "claude", "a", &[("memory", "remember".into())])
            .unwrap();
        for (i, id) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            chat(
                &mut store,
                id,
                &[&format!("unique-{id}")],
                1_000 * (i as i64 + 1),
            );
        }
        (sandbox, store)
    };
    let (total, rolled) = {
        let (_box, mut store) = setup(format!("{name}-base"));
        let mut fake = Fake::new(3, fake_sources);
        let report = publish(&mut store, &mut fake, engine).unwrap();
        (fake.mutations, report.rollovers)
    };
    for lose_request in [false, true] {
        for point in 0..total {
            let at = format!("{name} point {point} lost={lose_request}");
            let (_box, mut store) = setup(format!("{name}-{lose_request}-{point}"));
            let mut fake = Fake::new(3, fake_sources);
            fake.fail_after = Some(point);
            fake.lose_request = lose_request;
            assert!(publish(&mut store, &mut fake, engine).is_err(), "{at}");
            fake.offline = false;
            fake.fail_after = None;
            let report =
                publish(&mut store, &mut fake, engine).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert!(report.conflicts.is_empty(), "{at}: {:?}", report.conflicts);
            let all = fake.everything();
            for id in ["a", "b", "c", "d", "e"] {
                let copies = all.matches(&format!("unique-{id}")).count();
                // A rollover summary legitimately repeats text of the old notebook.
                assert!(
                    copies == 1 || (rolled > 0 && copies > 1),
                    "{at}: chat {id} x{copies}"
                );
            }
            for book in fake.books.keys() {
                assert!(
                    !fake.contents(book).iter().any(String::is_empty),
                    "{at}: orphan"
                );
            }
            let again = publish(&mut store, &mut fake, engine).unwrap();
            assert_eq!(
                (again.created, again.updated, again.deleted, again.sources),
                (0, 0, 0, 0),
                "{at}: replay must be quiet"
            );
        }
    }
}

#[test]
fn crash_during_compaction_resumes() {
    let mut small = limits(3, 5);
    small.source_words = 90;
    crash_sweep("crash-compact", small, 5);
}

#[test]
fn crash_during_rollover_resumes() {
    let mut small = limits(3, 1);
    small.source_words = 45;
    crash_sweep("crash-rollover", small, 40);
}

#[test]
fn probe_tells_freed_slots_from_held_ones() {
    for (tombstones, expected) in [(false, "freed"), (true, "not_freed")] {
        let mut fake = Fake::new(5, 50);
        fake.tombstones_count = tombstones;
        let outcome = probe::run(&mut fake, limits(5, 50), false).unwrap();
        assert_eq!(outcome.verdict, expected, "{:#?}", outcome.report);
        assert_eq!(fake.books.len(), 1, "scratch notebook removed");
    }
    let mut lax = Fake::new(100, 50);
    let outcome = probe::run(&mut lax, limits(5, 50), false).unwrap();
    assert_eq!(outcome.verdict, "limit_not_enforced");
}

/// The live report: the API accepted note 501, the notebook was full and publishing
/// stopped. Merging must now run, and the client must keep to the limit on its own.
#[test]
fn unenforced_limit_still_merges_old_notes_and_keeps_the_cap() {
    let (_box, mut store) = Sandbox::new("unenforced");
    let mut fake = Fake::new(100, 5);
    for (i, id) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        chat(
            &mut store,
            id,
            &[&format!("first-{id}")],
            1_000 * (i as i64 + 1),
        );
    }
    let mut small = limits(3, 5);
    small.source_words = 90;
    store
        .db
        .execute(
            "INSERT INTO nb_probe VALUES(?,'limit_not_enforced','',0)",
            [ACCOUNT],
        )
        .unwrap();
    let report = publish(&mut store, &mut fake, small).unwrap();
    assert!(report.sources >= 1 && report.deleted >= 1, "{report:?}");
    assert!(fake.contents("nb").len() <= 3);
    let sources: String = fake.books["nb"]
        .sources
        .iter()
        .map(|s| s.2.clone())
        .collect();
    assert!(sources.contains("first-a"), "oldest chat kept in a source");

    for verdict in ["not_freed", "content_mismatch", "inconclusive"] {
        assert!(!probe::allows_compaction(Some(verdict)));
    }
    assert!(!probe::allows_compaction(None));
}

#[test]
fn plan_counts_notes_and_sources() {
    let (_box, mut store) = Sandbox::new("plan");
    for i in 0..5 {
        chat(&mut store, &i.to_string(), &["x"], i);
    }
    let mut small = limits(3, 5);
    small.source_words = 90;
    let plan = plan(&store, small).unwrap();
    assert_eq!((plan.chats, plan.chat_notes), (5, 5));
    assert!(plan.notes <= 3 && plan.sources >= 1 && plan.notebooks == 1);
}

#[test]
fn source_comparison_needs_the_whole_text() {
    assert!(same_source("# A\n- b c\n====\n", "A b  c"));
    assert!(same_source("- b", "- b"));
    assert!(!same_source("alpha beta", "alpha"));
    assert!(!same_source("a-b", "ab"));
}

#[test]
fn an_unfinished_write_from_an_earlier_run_does_not_block_checkpoints() {
    let (_box, mut store) = Sandbox::new("stale-pending");
    let mut fake = Fake::new(10, 5);
    for (i, id) in ["a", "b", "c"].iter().enumerate() {
        chat(&mut store, id, &["one"], 1_000 * (i as i64 + 1));
    }
    publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    // The newest chat changed, was journaled, and the update never reached the server.
    chat(&mut store, "c", &["one", "two"], 3_000);
    store
        .db
        .execute(
            "UPDATE nb_note SET pending_sha='never-sent' WHERE key=(SELECT 'chat:'||id FROM conversation WHERE native_id='c')",
            [],
        )
        .unwrap();
    chat(&mut store, "a", &["one", "two"], 1_000);
    chat(&mut store, "b", &["one", "two"], 2_000);
    let report = publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    assert_eq!(report.updated, 3);
}

#[test]
fn a_removed_verified_source_is_restored_before_notes_are_deleted() {
    let (_box, mut store) = Sandbox::new("lost-source");
    let mut fake = Fake::new(2, 5);
    prove(&store);
    for (i, id) in ["a", "b", "c"].iter().enumerate() {
        chat(
            &mut store,
            id,
            &[&format!("unique-{id}")],
            1_000 * (i as i64 + 1),
        );
    }
    let mut small = limits(2, 5);
    small.source_words = 45;
    // Drop the connection right after the source was added, then lose that source.
    fake.fail_after = Some(4);
    assert!(publish(&mut store, &mut fake, small).is_err());
    assert_eq!(fake.books["nb"].sources.len(), 1);
    fake.offline = false;
    fake.fail_after = None;
    fake.books.get_mut("nb").unwrap().sources.clear();
    publish(&mut store, &mut fake, small).unwrap();
    assert!(fake.everything().contains("unique-a"));
}

#[test]
fn published_notes_show_attachment_lines_and_the_archive_keeps_the_original() {
    let (_box, mut store) = Sandbox::new("projection");
    let mut fake = Fake::new(10, 5);
    let raw = "[Drive image: a]\nAttachment metadata: [{\"source\":\"ai_studio_drive_ref\",\"status\":\"blocked_drive_auth\",\"id\":\"a\"},{\"source\":\"ai_studio_drive_ref\",\"status\":\"blocked_drive_auth\",\"id\":\"b\"}]";
    store
        .save(&Conversation {
            service: "ai_studio",
            account: "a".into(),
            id: "p".into(),
            title: "Prompt".into(),
            messages: vec![Message {
                id: "m".into(),
                role: Role::User,
                at_ms: 1,
                model: None,
                effort: None,
                text: raw.into(),
            }],
        })
        .unwrap();
    publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    let note = &fake.contents("nb")[0];
    assert!(note.contains("[Drive image: a]\nDrive ID: b"));
    assert!(!note.contains("Attachment metadata") && !note.contains("Drive ID: a"));
    let kept: String = store
        .db
        .query_row("SELECT text FROM message", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, raw);
}

#[test]
fn same_source_accepts_live_notebooklm_markdown_and_entity_normalization() {
    let sent = "========================================\nCONVERSATION: probe\n# Heading\n- item * star\n**bold** <b>html</b> &amp; \\ \"quotes\"\n\n    indented\tTab\nМонгол бичвэр 🚀\nEND";
    let read = "========================================   CONVERSATION: probe Heading item * star   bold   <b> html </b>  & \\ \"quotes\" indented\tTab   Монгол бичвэр 🚀   END";
    assert!(same_source(sent, read));
}

fn packing(recent_notes: usize) -> Limits {
    let mut limits = limits(20, 10);
    limits.source_words = 200;
    limits.recent_notes = recent_notes;
    limits
}

fn five_chats(store: &mut Store) {
    for (i, id) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        let text = format!("unique-{id}");
        chat(store, id, &[&text], 1_000 * (i as i64 + 1));
    }
}

#[test]
fn an_old_backlog_becomes_text_sources_and_the_newest_chats_stay_notes() {
    let (_box, mut store) = Sandbox::new("backlog");
    let mut fake = Fake::new(20, 10);
    five_chats(&mut store);
    let planned = plan(&store, packing(2)).unwrap();
    let first = publish(&mut store, &mut fake, packing(2)).unwrap();
    assert_eq!((first.created, first.deleted), (2, 0));
    assert!(first.sources >= 1);
    assert_eq!(
        (planned.chats, planned.notes, planned.sources),
        (5, 2, first.sources)
    );
    let notes = fake.contents("nb").join("\n");
    assert!(notes.contains("unique-d") && notes.contains("unique-e"));
    assert!(!notes.contains("unique-c"));

    let before = fake.mutations;
    publish(&mut store, &mut fake, packing(2)).unwrap();
    assert_eq!(
        fake.mutations, before,
        "packed chats are not a backlog again"
    );

    // A packed chat that continues gets a note with only the new message.
    chat(&mut store, "a", &["unique-a", "later-a"], 1_000);
    let next = publish(&mut store, &mut fake, packing(2)).unwrap();
    assert_eq!((next.created, next.sources), (1, 0));
    assert_eq!(fake.everything().matches("unique-a").count(), 1);
    assert!(fake.contents("nb").iter().any(|c| c.contains("later-a")));
}

#[test]
fn a_backlog_too_small_for_a_source_or_unreadable_stays_in_notes() {
    let (_box, mut store) = Sandbox::new("backlog-small");
    let mut fake = Fake::new(20, 10);
    five_chats(&mut store);
    let mut roomy = packing(2);
    roomy.source_words = 100_000;
    let report = publish(&mut store, &mut fake, roomy).unwrap();
    assert_eq!((report.created, report.sources), (5, 0));

    let (_box, mut store) = Sandbox::new("backlog-corrupt");
    let mut fake = Fake::new(20, 10);
    fake.corrupt_sources = true;
    five_chats(&mut store);
    let err = publish(&mut store, &mut fake, packing(2))
        .unwrap_err()
        .to_string();
    assert!(err.contains("differs"), "{err}");
    assert!(fake.books["nb"].sources.is_empty());
}

#[test]
fn a_few_small_chats_before_a_large_one_do_not_stop_packing() {
    let (_box, mut store) = Sandbox::new("backlog-gap");
    let mut fake = Fake::new(20, 10);
    chat(&mut store, "small", &["tiny"], 1_000);
    // One-letter words keep the chat in one part and close to the source limit.
    let large = "w ".repeat(900);
    chat(&mut store, "large", &[&large], 2_000);
    chat(&mut store, "new", &["fresh"], 3_000);
    let mut engine = packing(1);
    // "small" alone is under a tenth, and "large" does not fit next to it.
    engine.source_words = 960;
    engine.note_units = 10_000;
    let report = publish(&mut store, &mut fake, engine).unwrap();
    assert_eq!(report.sources, 1);
    assert!(fake.books["nb"].sources[0].2.contains("Chat large"));
    assert!(fake.contents("nb").iter().any(|c| c.contains("tiny")));
}

#[test]
fn crash_during_backlog_packing_resumes() {
    let mut engine = packing(2);
    engine.notes = 3;
    crash_sweep("crash-backlog", engine, 10);
}

#[test]
fn an_ingesting_source_is_kept_unread_and_its_chats_wait_for_it() {
    let (_box, mut store) = Sandbox::new("ingesting");
    let mut fake = Fake::new(50, 10);
    five_chats(&mut store);
    fake.ingesting = true;
    let first = publish(&mut store, &mut fake, packing(1)).unwrap();
    assert!(first.pending > 0 && first.sources == 0 && first.conflicts.is_empty());
    assert_eq!(
        fake.source_reads, 0,
        "nothing is downloaded before it is ready"
    );
    let sources = fake.books["nb"].sources.len();
    assert_eq!(fake.books["nb"].notes.len(), 1, "held chats are not notes");

    fake.ingesting = false;
    let second = publish(&mut store, &mut fake, packing(1)).unwrap();
    assert_eq!((second.pending, second.sources), (0, sources));
    assert_eq!(fake.books["nb"].sources.len(), sources, "no second copy");
    assert_eq!(fake.source_reads, sources);
}

#[test]
fn creations_in_flight_during_a_crash_are_reused_not_repeated() {
    let (_box, mut store) = Sandbox::new("inflight");
    let mut fake = Fake::new(20, 5);
    for (i, id) in ["a", "b", "c", "d"].iter().enumerate() {
        chat(&mut store, id, &[id], 1_000 * (i as i64 + 1));
    }
    let mut engine = limits(20, 5);
    engine.batch = 4;
    fake.crash_after_creating = true;
    assert!(publish(&mut store, &mut fake, engine).is_err());
    assert_eq!(fake.books["nb"].notes.len(), 4);
    publish(&mut store, &mut fake, engine).unwrap();
    assert_eq!(fake.books["nb"].notes.len(), 4, "empty notes are claimed");
    assert!(fake.contents("nb").iter().all(|c| !c.is_empty()));
}

#[test]
fn a_skipped_chat_is_published_again_when_its_note_is_removed() {
    let (_box, mut store) = Sandbox::new("stamp");
    let mut fake = Fake::new(10, 5);
    chat(&mut store, "a", &["hello"], 1_000);
    publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    fake.books.get_mut("nb").unwrap().notes[0].1 = None;
    let again = publish(&mut store, &mut fake, limits(10, 5)).unwrap();
    assert_eq!(again.created, 1);
    assert_eq!(fake.contents("nb").len(), 1);
}

#[test]
fn imports_are_not_locked_out_while_publishing() {
    let (sandbox, mut store) = Sandbox::new("shared");
    let mut fake = Fake::new(10, 5);
    chat(&mut store, "a", &["hello"], 1_000);
    fake.import_root = Some(sandbox.0.clone());
    assert_eq!(
        publish(&mut store, &mut fake, limits(10, 5))
            .unwrap()
            .created,
        1
    );
}

/// Five chats are packed, then two older ones arrive: a backlog for a second run.
fn second_backlog(name: &str) -> (Sandbox, Store, Fake, usize) {
    let (sandbox, mut store) = Sandbox::new(name);
    let mut fake = Fake::new(20, 10);
    five_chats(&mut store);
    let mut roomy = packing(2);
    roomy.source_words = 400;
    publish(&mut store, &mut fake, roomy).unwrap();
    let sources = fake.books["nb"].sources.len();
    for id in ["x", "y"] {
        chat(&mut store, id, &[&format!("unique-{id}")], 10);
    }
    (sandbox, store, fake, sources)
}

fn appending() -> Limits {
    let mut limits = packing(2);
    limits.source_words = 400;
    limits
}

#[test]
fn a_later_backlog_is_appended_without_a_new_source() {
    let (_box, mut store, mut fake, sources) = second_backlog("append");
    publish(&mut store, &mut fake, appending()).unwrap();
    assert_eq!((fake.appends, fake.books["nb"].sources.len()), (1, sources));
    for id in ["a", "x", "y"] {
        assert_eq!(
            fake.everything().matches(&format!("unique-{id}")).count(),
            1
        );
    }
    let before = fake.mutations;
    publish(&mut store, &mut fake, appending()).unwrap();
    assert_eq!((fake.mutations, fake.appends), (before, 1));
}

#[test]
fn an_interrupted_append_is_finished_once_and_a_refused_one_loses_nothing() {
    let (_box, mut store, mut fake, sources) = second_backlog("append-crash");
    fake.drop_after_append = true;
    assert!(publish(&mut store, &mut fake, appending()).is_err());
    (fake.drop_after_append, fake.offline) = (false, false);
    publish(&mut store, &mut fake, appending()).unwrap();
    assert_eq!((fake.appends, fake.books["nb"].sources.len()), (1, sources));
    assert_eq!(fake.everything().matches("unique-x").count(), 1);

    let (_box, mut store, mut fake, _) = second_backlog("append-refused");
    fake.refuse_appends = true;
    publish(&mut store, &mut fake, appending()).unwrap();
    assert_eq!(fake.appends, 0);
    for id in ["x", "y"] {
        assert_eq!(
            fake.everything().matches(&format!("unique-{id}")).count(),
            1
        );
    }
}

#[test]
fn a_mind_map_is_recognised() {
    assert!(is_mind_map(r#"{"name":"m","children":[]}"#));
    assert!(is_mind_map(r#" {"nodes":[]}"#));
    assert!(!is_mind_map("My \"children\": Alice"));
}
