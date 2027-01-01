//! Live check of the note RPCs and, above all, whether deleting a note frees its slot.
//! It works only inside a new scratch notebook that it creates and removes.

use crate::{
    model::Result,
    nblm::Remote,
    publish::{Limits, content_sha, source_matches},
};

/// The only verdict that allows notes to be deleted to make room.
pub const FREED: &str = "freed";
/// The server accepted a note past the limit, so it cannot refuse one because of
/// deleted rows either. The publisher keeps to the limit itself.
pub const UNENFORCED: &str = "limit_not_enforced";

/// Merging is safe for the content in any case (a note goes only after its text was read
/// back from a source). The verdict decides whether it also makes room.
pub fn allows_compaction(verdict: Option<&str>) -> bool {
    matches!(verdict, Some(FREED | UNENFORCED))
}

const SAMPLE: &str = "========================================\nCONVERSATION: probe\n# Heading\n- item * star\n**bold** <b>html</b> &amp; \\ \"quotes\"\n\n    indented\tTab\nМонгол бичвэр 🚀\nEND";

pub struct Outcome {
    pub verdict: &'static str,
    pub report: Vec<String>,
}

fn holds(remote: &mut impl Remote, nb: &str, id: &str, content: &str) -> Result<bool> {
    Ok(remote
        .notes(nb)?
        .live
        .iter()
        .any(|n| n.id == id && content_sha(&n.content) == content_sha(content)))
}

fn examine(
    remote: &mut impl Remote,
    nb: &str,
    limits: Limits,
    log: &mut dyn FnMut(String),
) -> Result<&'static str> {
    // A content difference is reported but never skips the slot test.
    let mut exact = true;
    let id = remote.create_note(nb)?;
    for (step, content) in [
        ("create", SAMPLE.to_owned()),
        ("update", format!("{SAMPLE}\n2")),
    ] {
        remote.update_note(nb, &id, "NB probe", &content)?;
        if !holds(remote, nb, &id, &content)? {
            exact = false;
            log(format!("{step}: read-back differs"));
        } else {
            log(format!("{step} + read: exact"));
        }
    }
    let large: String = "Үг word\n"
        .chars()
        .cycle()
        .take(limits.note_units)
        .collect();
    remote.update_note(nb, &id, "NB probe", &large)?;
    if !holds(remote, nb, &id, &large)? {
        exact = false;
        log(format!(
            "{} character note: read-back differs",
            limits.note_units
        ));
    } else {
        log(format!("{} character note: exact", limits.note_units));
    }

    let source = remote.add_text(nb, "NB probe source", SAMPLE)?;
    if !source_matches(remote, nb, &source, SAMPLE)? {
        exact = false;
        log("text source: read-back differs".to_owned());
    } else {
        log("text source add + full read-back: match".to_owned());
    }
    remote.delete_source(nb, &source)?;

    remote.delete_notes(nb, std::slice::from_ref(&id))?;
    let after = remote.notes(nb)?;
    if after.live.iter().any(|n| n.id == id) {
        log("delete: note still listed".to_owned());
        return Ok("not_freed");
    }
    log(format!(
        "delete: gone; soft-deleted row kept: {}",
        after.deleted.contains(&id)
    ));

    log(format!("filling {} note slots…", limits.notes));
    let mut held = Vec::new();
    for n in 1..=limits.notes {
        match remote.create_note(nb) {
            Ok(id) => {
                held.push(id);
                if n % 25 == 0 || n == limits.notes {
                    let pct = (n * 100) / limits.notes;
                    log(format!("progress: {n}/{} ({pct}%)", limits.notes));
                }
            }
            Err(e) => {
                log(format!("create refused at {n}/{}: {e}", limits.notes));
                // The one deleted note above may still be holding the last slot.
                return Ok(if n == limits.notes {
                    "not_freed"
                } else {
                    "inconclusive"
                });
            }
        }
    }
    if remote.create_note(nb).is_ok() {
        log(format!(
            "note {} was accepted: the limit was not enforced",
            limits.notes + 1
        ));
        return Ok(if exact {
            UNENFORCED
        } else {
            "content_mismatch"
        });
    }
    log(format!(
        "note {} refused while {} are live",
        limits.notes + 1,
        limits.notes
    ));
    for cycle in 1..=3 {
        let Some(victim) = held.pop() else { break };
        remote.delete_notes(nb, std::slice::from_ref(&victim))?;
        match remote.create_note(nb) {
            Ok(id) => held.insert(0, id),
            Err(e) => {
                log(format!("cycle {cycle}: create after delete refused: {e}"));
                return Ok("not_freed");
            }
        }
        log(format!("cycle {cycle}: delete then create succeeded"));
    }
    // Many tombstones at once, as a merge leaves them.
    let bulk = held.len().min(100);
    let victims = held.split_off(held.len() - bulk);
    remote.delete_notes(nb, &victims)?;
    for n in 1..=bulk {
        if let Err(e) = remote.create_note(nb) {
            log(format!("bulk refill refused at {n}/{bulk}: {e}"));
            return Ok("not_freed");
        }
        if n % 25 == 0 || n == bulk {
            let pct = (n * 100) / bulk;
            log(format!("bulk refill: {n}/{bulk} ({pct}%)"));
        }
    }
    log(format!("{bulk} deleted together, {bulk} created again"));
    if remote.create_note(nb).is_ok() {
        log("the limit stopped being enforced during the test".to_owned());
        return Ok("inconclusive");
    }
    log("slots: deleting a note frees its slot".to_owned());
    Ok(if exact { FREED } else { "content_mismatch" })
}

pub fn run(remote: &mut impl Remote, limits: Limits, echo: bool) -> Result<Outcome> {
    let mut report = Vec::new();
    let notebook = remote.create_notebook("NB Probe (safe to delete)")?;
    let mut log = |line: String| {
        if echo {
            println!("{line}");
        }
        report.push(line);
    };
    log(format!("scratch notebook {notebook}"));
    let verdict = match examine(remote, &notebook, limits, &mut log) {
        Ok(verdict) => verdict,
        Err(e) => {
            log(format!("stopped: {e}"));
            "inconclusive"
        }
    };
    match remote.delete_notebook(&notebook) {
        Ok(()) => log("scratch notebook removed".to_owned()),
        Err(e) => log(format!(
            "scratch notebook {notebook} could not be removed: {e}"
        )),
    }
    log(format!("verdict: {verdict}"));
    Ok(Outcome { verdict, report })
}

/// A bounded live CRUD smoke test. It touches only a fresh temporary notebook:
/// create one note, update it once, read both versions back, then remove the notebook.
pub fn smoke(remote: &mut impl Remote) -> Result<Vec<String>> {
    const NOTE_TITLE_V1: &str = "NB smoke create";
    const NOTE_TITLE_V2: &str = "NB smoke update";
    const NOTE_BODY_V1: &str = "NotebookLM CRUD smoke test v1. Монгол текст.";
    const NOTE_BODY_V2: &str = "NotebookLM CRUD smoke test v2. Updated read-back.";

    let notebook = remote.create_notebook("NB Smoke (temporary)")?;
    let result = (|| -> Result<Vec<String>> {
        let initial = remote.notes(&notebook)?;
        if !initial.live.is_empty() || !initial.deleted.is_empty() {
            return Err("new scratch notebook was not empty".into());
        }

        let note = remote.create_note(&notebook)?;
        let mut report = vec!["temporary notebook created".to_owned()];

        for (title, body, label) in [
            (NOTE_TITLE_V1, NOTE_BODY_V1, "create/read"),
            (NOTE_TITLE_V2, NOTE_BODY_V2, "update/read"),
        ] {
            remote.update_note(&notebook, &note, title, body)?;
            let inventory = remote.notes(&notebook)?;
            let read_back = inventory.live.iter().find(|entry| entry.id == note);
            match read_back {
                Some(entry) if entry.title == title && entry.content == body => {
                    report.push(format!("{label}: exact"));
                }
                _ => return Err(format!("{label}: note read-back mismatch").into()),
            }
        }

        const SOURCE_BODY: &str =
            "NotebookLM text-source smoke test. Full read-back. Монгол текст.";
        let source = remote.add_text(&notebook, "NB smoke source", SOURCE_BODY)?;
        if !source_matches(remote, &notebook, &source, SOURCE_BODY)? {
            return Err("text source add/read: read-back mismatch".into());
        }
        report.push("text source add + full read-back: verified".to_owned());
        Ok(report)
    })();

    match (result, remote.delete_notebook(&notebook)) {
        (Ok(mut report), Ok(())) => {
            report.push("temporary notebook deleted".to_owned());
            Ok(report)
        }
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(cleanup)) => Err(format!(
            "CRUD smoke passed but scratch cleanup failed for {notebook}: {cleanup}"
        )
        .into()),
        (Err(error), Err(cleanup)) => Err(format!(
            "CRUD smoke failed: {error}; scratch cleanup failed for {notebook}: {cleanup}"
        )
        .into()),
    }
}
