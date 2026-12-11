//! What a save channel holds, and what a push would make of it — worked out here rather than asked
//! of RomM.
//!
//! A channel is one playthrough of one game. Its snapshots are immutable, each the whole of a save
//! and a bank of states at one moment, and the channel's *current* is the one a device plays from.
//! RomM identifies a snapshot's content by a digest it computes, and that digest is the sync's
//! equality test: two snapshots with the same digest hold the same progress, whatever device or
//! emulator wrote them.
//!
//! The digest is a pure function of the content, so this module computes it too. That is what makes
//! the common case free: a sweep that finds the local save already matching the channel's current
//! can say so without a request, and a push that would change nothing is never sent. The two halves
//! that have to agree with RomM to the byte are both here:
//!
//! - [`Content::digest`] — `sha256` over the same canonical JSON RomM hashes
//!   (`handler/snapshots/manifest.snapshot_digest`).
//! - [`resolve`] — how a manifest's omissions are filled from its parent
//!   (`handler/snapshots/manifest.resolve`), since a push declares only what changed and the
//!   snapshot it makes is the parent with those changes applied.
//!
//! A manifest that names its save by `copy_of` has no local answer — only the server knows what it
//! will copy — so [`resolve`] returns None rather than a digest that would be wrong.

use std::collections::BTreeMap;

use sha2::{Digest as _, Sha256};

use crate::romm::models::{Manifest, SaveFormat, SaveShape, Snapshot};

/// The save of a resolved snapshot, by the hash of its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// RomM's content hash — see [`crate::sync::hash::of_upload`].
    pub hash: String,
    pub shape: Option<SaveShape>,
    pub format: Option<SaveFormat>,
}

/// A snapshot's content once its parent has filled what it left out: one save, and a bank of states
/// by core and slot. This is what a digest is over, and all it is over — no device, no emulator, no
/// time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    pub save: Option<Saved>,
    /// Core → slot → content hash.
    pub bank: BTreeMap<String, BTreeMap<String, String>>,
}

impl Content {
    /// What `snapshot` holds, as RomM sent it. A save or state RomM has not hashed is left out: it
    /// cannot take part in a digest, and a content that quietly carried it would compare equal to
    /// one that did not hold it at all.
    pub fn of(snapshot: &Snapshot) -> Self {
        let save = snapshot.save.as_ref().and_then(|s| {
            Some(Saved {
                hash: s.content_hash.clone()?,
                shape: s.shape.as_deref().and_then(SaveShape::parse),
                format: s.format.as_deref().and_then(SaveFormat::parse),
            })
        });
        let bank = snapshot
            .states
            .iter()
            .filter_map(|(core, slots)| {
                let slots: BTreeMap<String, String> = slots
                    .iter()
                    .filter_map(|(slot, state)| Some((slot.clone(), state.content_hash.clone()?)))
                    .collect();
                (!slots.is_empty()).then(|| (core.clone(), slots))
            })
            .collect();
        Self { save, bank }
    }

    /// RomM's digest of this content, `sha256:` and the hex as the API gives it — so it compares
    /// against [`Snapshot::digest`] as it stands.
    pub fn digest(&self) -> String {
        let hex: String = Sha256::digest(self.canonical().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        format!("sha256:{hex}")
    }

    /// Whether `snapshot` already holds exactly this — the one test that decides a push is not
    /// worth making.
    pub fn matches(&self, snapshot: &Snapshot) -> bool {
        !snapshot.digest.is_empty() && snapshot.digest == self.digest()
    }

    /// The canonical JSON RomM hashes: Python's `json.dumps(sort_keys=True,
    /// separators=(",", ":"))`, whose field order is alphabetical rather than declared and whose
    /// strings escape everything outside printable ASCII.
    fn canonical(&self) -> String {
        let mut out = String::from("{\"save\":");
        match &self.save {
            None => out.push_str("null"),
            Some(save) => {
                // Alphabetical, as `sort_keys` leaves them: format, hash, shape.
                out.push_str("{\"format\":");
                out.push_str(&quoted(save.format.map(SaveFormat::as_str)));
                out.push_str(",\"hash\":");
                out.push_str(&quoted(Some(save.hash.as_str())));
                out.push_str(",\"shape\":");
                out.push_str(&quoted(save.shape.map(SaveShape::as_str)));
                out.push('}');
            }
        }
        out.push_str(",\"states\":{");
        let mut cores = self.bank.iter().filter(|(_, slots)| !slots.is_empty()).peekable();
        while let Some((core, slots)) = cores.next() {
            out.push_str(&quoted(Some(core)));
            out.push_str(":{");
            let mut entries = slots.iter().peekable();
            while let Some((slot, hash)) = entries.next() {
                out.push_str(&quoted(Some(slot)));
                out.push(':');
                out.push_str(&quoted(Some(hash)));
                if entries.peek().is_some() {
                    out.push(',');
                }
            }
            out.push('}');
            if cores.peek().is_some() {
                out.push(',');
            }
        }
        out.push_str("}}");
        out
    }
}

/// The snapshot a push would make: `manifest`'s content with whatever it leaves out taken from
/// `parent`.
///
/// None when the answer is the server's to give — a save named by `copy_of`, whose hash is whatever
/// the copied save turns out to hold. Everything else is decided here, so a caller can compare the
/// result's digest with the channel's current and send nothing when they agree.
///
/// A hardcore snapshot holds no states at all, however many the parent had: RomM drops the bank
/// rather than carry it, and so does this.
pub fn resolve(manifest: &Manifest, parent: Option<&Content>) -> Option<Content> {
    let save = match &manifest.save {
        // Left out of the manifest: the parent's save carries over.
        None => parent.and_then(|p| p.save.clone()),
        // Explicitly null: the snapshot has no save.
        Some(None) => None,
        Some(Some(entry)) => match (&entry.hash, entry.copy_of) {
            (Some(hash), _) => Some(Saved { hash: hash.clone(), shape: entry.shape, format: entry.format }),
            // Only the server knows what a copy holds.
            (None, Some(_)) => return None,
            (None, None) => None,
        },
    };
    if manifest.is_hardcore {
        return Some(Content { save, bank: BTreeMap::new() });
    }
    let mut bank = parent.map(|p| p.bank.clone()).unwrap_or_default();
    for (core, slots) in &manifest.states {
        if slots.is_empty() {
            // A core listed with no slots is removed; one listed with slots replaces all of its.
            bank.remove(core);
        } else {
            bank.insert(core.clone(), slots.clone());
        }
    }
    Some(Content { save, bank })
}

/// One JSON string, escaped as Python's `json.dumps` with `ensure_ascii` does — or `null`.
///
/// Everything outside printable ASCII goes to `\uXXXX`, astral characters as a surrogate pair, which
/// is where this parts company with any ordinary JSON writer. Core and slot names are the only
/// values that could reach it, and RomM's own are ASCII, but the digest is an equality test: it has
/// to agree on the values it will never see as much as on the ones it will.
fn quoted(value: Option<&str>) -> String {
    let Some(value) = value else { return "null".to_string() };
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ' '..='~' => out.push(c),
            _ => {
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::romm::models::{SaveEntry, SnapshotSave, SnapshotState};

    fn saved(hash: &str, shape: SaveShape, format: SaveFormat) -> Saved {
        Saved { hash: hash.to_string(), shape: Some(shape), format: Some(format) }
    }

    fn bank(entries: &[(&str, &[(&str, &str)])]) -> BTreeMap<String, BTreeMap<String, String>> {
        entries
            .iter()
            .map(|(core, slots)| {
                (core.to_string(), slots.iter().map(|(s, h)| (s.to_string(), h.to_string())).collect())
            })
            .collect()
    }

    const HASH: &str = "0123456789abcdef0123456789abcdef";

    /// The digests RomM's own `snapshot_digest` gives for these contents. Each line below the
    /// digest is the canonical JSON it hashes, so a mismatch says which rule drifted.
    #[test]
    fn a_contents_digest_is_the_one_romm_computes_for_it() {
        let empty = Content::default();
        assert_eq!(empty.canonical(), r#"{"save":null,"states":{}}"#);
        assert_eq!(empty.digest(), "sha256:688a6d1b0e001e6d5c283143760b3239bd8409cda87fd5851ca2a3917fad3445");

        let save_only = Content { save: Some(saved(HASH, SaveShape::Single, SaveFormat::Native)), ..Default::default() };
        assert_eq!(
            save_only.canonical(),
            r#"{"save":{"format":"native","hash":"0123456789abcdef0123456789abcdef","shape":"SINGLE"},"states":{}}"#
        );
        assert_eq!(save_only.digest(), "sha256:e498ea335a33431d966a4d757c23de1b514f76de670c69f376bdc9690d3f4994");

        let both = Content {
            save: Some(saved(HASH, SaveShape::Multi, SaveFormat::Neutral)),
            bank: bank(&[
                ("snes9x", &[("auto", &"a".repeat(32)), ("state2", &"b".repeat(32))]),
                ("bsnes", &[("auto", &"c".repeat(32))]),
            ]),
        };
        assert_eq!(both.digest(), "sha256:4c919a57d9ec9ea4d378596e48ae4028d9e9af821d518497e11a98dd3b8ee20f");

        // A core with no slots is not in the digest at all, so it reads as the core being gone
        // rather than as a core that is there and empty.
        let states_only = Content { save: None, bank: bank(&[("snes9x", &[("auto", &"d".repeat(32))]), ("gone", &[])]) };
        assert_eq!(states_only.canonical(), r#"{"save":null,"states":{"snes9x":{"auto":"dddddddddddddddddddddddddddddddd"}}}"#);
        assert_eq!(states_only.digest(), "sha256:4a809db08f75af3ba9341314947a9a152ab7432c6a4d1b55c47524d691170241");

        let bare = Content { save: Some(Saved { hash: HASH.to_string(), shape: None, format: None }), ..Default::default() };
        assert_eq!(bare.digest(), "sha256:4c5c31e54106bcb485a488be13a492e7aee9ac3f1a8ea7b4cff36870e744bb33");
    }

    #[test]
    fn a_name_outside_printable_ascii_is_escaped_the_way_python_escapes_it() {
        // `json.dumps(..., ensure_ascii=True)`: printable ASCII as itself, the short escapes where
        // Python has them, everything else `\uXXXX` — and an astral character as a surrogate pair.
        assert_eq!(quoted(Some("plain")), r#""plain""#);
        assert_eq!(quoted(Some("a\"b\\c")), r#""a\"b\\c""#);
        assert_eq!(quoted(Some("\u{8}\u{c}\n\r\t")), r#""\b\f\n\r\t""#);
        assert_eq!(quoted(Some("\u{0}\u{1f}\u{7f}")), r#""\u0000\u001f\u007f""#);
        assert_eq!(quoted(Some("\u{e5}")), "\"\\u00e5\"");
        assert_eq!(quoted(Some("\u{1f600}")), "\"\\ud83d\\ude00\"");
        assert_eq!(quoted(None), "null");
    }

    fn snapshot(json: &str) -> Snapshot {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_snapshots_content_is_read_from_what_romm_hashed_and_unhashed_entries_are_left_out() {
        let full = Snapshot {
            save: Some(SnapshotSave {
                content_hash: Some(HASH.to_string()),
                shape: Some("MULTI".to_string()),
                format: Some("neutral".to_string()),
                ..Default::default()
            }),
            states: [(
                "snes9x".to_string(),
                [
                    ("auto".to_string(), SnapshotState { content_hash: Some("a".repeat(32)), ..Default::default() }),
                    // Never hashed by RomM, so it takes no part in the digest.
                    ("state2".to_string(), SnapshotState::default()),
                ]
                .into_iter()
                .collect(),
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let content = Content::of(&full);
        assert_eq!(content.save, Some(saved(HASH, SaveShape::Multi, SaveFormat::Neutral)));
        assert_eq!(content.bank, bank(&[("snes9x", &[("auto", &"a".repeat(32))])]));

        let unhashed = Snapshot { save: Some(SnapshotSave::default()), ..Default::default() };
        assert_eq!(Content::of(&unhashed), Content::default(), "a save RomM never hashed is no save for a digest");
    }

    #[test]
    fn a_content_matches_a_snapshot_only_when_romms_own_digest_agrees() {
        let content = Content { save: Some(saved(HASH, SaveShape::Single, SaveFormat::Native)), ..Default::default() };
        let digest = content.digest();
        assert!(content.matches(&snapshot(&format!(r#"{{"id": 1, "digest": "{digest}"}}"#))));
        assert!(!content.matches(&snapshot(r#"{"id": 1, "digest": "sha256:something-else"}"#)));
        assert!(
            !content.matches(&snapshot(r#"{"id": 1}"#)),
            "a snapshot that states no digest is not a match, since nothing was compared"
        );
    }

    #[test]
    fn a_manifest_that_says_nothing_about_the_save_keeps_the_parents() {
        let parent = Content {
            save: Some(saved(HASH, SaveShape::Single, SaveFormat::Native)),
            bank: bank(&[("snes9x", &[("auto", &"a".repeat(32))])]),
        };
        let carried = resolve(&Manifest::default(), Some(&parent)).unwrap();
        assert_eq!(carried, parent, "an empty manifest is the parent again");

        let cleared = resolve(&Manifest { save: Some(None), ..Default::default() }, Some(&parent)).unwrap();
        assert_eq!(cleared.save, None, "an explicit null clears the save");
        assert_eq!(cleared.bank, parent.bank, "and leaves the bank alone");

        let replaced = Manifest {
            save: Some(Some(SaveEntry::by_hash("f".repeat(32), SaveShape::Multi, SaveFormat::Neutral))),
            ..Default::default()
        };
        assert_eq!(resolve(&replaced, Some(&parent)).unwrap().save, Some(saved(&"f".repeat(32), SaveShape::Multi, SaveFormat::Neutral)));
    }

    #[test]
    fn a_listed_core_replaces_all_of_its_slots_and_an_empty_one_removes_the_core() {
        let parent = Content {
            save: None,
            bank: bank(&[
                ("snes9x", &[("auto", &"a".repeat(32)), ("state2", &"b".repeat(32))]),
                ("bsnes", &[("auto", &"c".repeat(32))]),
                ("mesen", &[("auto", &"d".repeat(32))]),
            ]),
        };
        let manifest = Manifest {
            states: bank(&[("snes9x", &[("auto", &"e".repeat(32))]), ("mesen", &[])]),
            ..Default::default()
        };
        let resolved = resolve(&manifest, Some(&parent)).unwrap();
        assert_eq!(
            resolved.bank,
            bank(&[("snes9x", &[("auto", &"e".repeat(32))]), ("bsnes", &[("auto", &"c".repeat(32))])]),
            "the listed core loses the slot it did not name, the empty core goes, the unmentioned core stays"
        );
    }

    #[test]
    fn a_hardcore_push_holds_no_states_whatever_its_parent_had() {
        let parent = Content { save: None, bank: bank(&[("snes9x", &[("auto", &"a".repeat(32))])]) };
        let manifest = Manifest {
            is_hardcore: true,
            states: bank(&[("bsnes", &[("auto", &"b".repeat(32))])]),
            ..Default::default()
        };
        assert!(resolve(&manifest, Some(&parent)).unwrap().bank.is_empty());
    }

    #[test]
    fn a_save_the_server_is_to_copy_has_no_digest_here() {
        let manifest = Manifest { save: Some(Some(SaveEntry::copied_from(7))), ..Default::default() };
        assert!(resolve(&manifest, None).is_none(), "only the server knows what it will copy");
        // Everything else about that push is still decidable, so the None is about the save alone.
        assert!(resolve(&Manifest::default(), None).is_some());
    }
}
