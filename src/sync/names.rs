//! Save names: what RomM calls a save, what an emulator calls it, and how the two are matched.
//!
//! Ported from the Kotlin app's `canonicalSaveName`, `gameBaseName` and `localSaveName`, whose
//! comments carry the cases each rule was written for.

/// A server save's name as an emulator would write it: RomM's history tag removed.
///
/// RomM files every upload into a history slot under a new name, adding the time it arrived —
/// `Golden Tactics (USA) [2026-06-29_13-48-43].srm`, or with milliseconds from its web player. No
/// emulator reads or writes that name. Left on, a pulled save would land where nothing opens it,
/// and the unchanged local copy would then upload beside it as a second save forever.
pub fn canonical(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('[') {
        match tag_len(&rest[open..]) {
            Some(len) => {
                out.push_str(rest[..open].trim_end());
                rest = &rest[open + len..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The length of the history tag at the start of `s`, brackets included, if that is what it is:
/// `[YYYY-MM-DD_HH-MM-SS]`, with a space for the underscore and an optional `-mmm` or `.mmm`.
fn tag_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let digits = |from: usize, n: usize| b.get(from..from + n).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    let is = |at: usize, c: &[u8]| b.get(at).is_some_and(|x| c.contains(x));

    let ok = is(0, b"[")
        && digits(1, 4) && is(5, b"-") && digits(6, 2) && is(8, b"-") && digits(9, 2)
        && is(11, b"_ ")
        && digits(12, 2) && is(14, b"-") && digits(15, 2) && is(17, b"-") && digits(18, 2);
    if !ok {
        return None;
    }
    let mut end = 20;
    if is(end, b"-.") {
        let millis = b[end + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=3).contains(&millis) {
            return None;
        }
        end += 1 + millis;
    }
    is(end, b"]").then_some(end + 1)
}

/// Letters and digits only, lowercased — the loosest form two names may be compared in.
pub fn punctuation_free(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A name with its `(Disc N)` tag removed, so every disc of a set reduces to the set.
///
/// A multi-disc game is one rom on RomM — a folder named for the set — but RetroArch names the save
/// after whatever it loaded, which for a single disc is `Game (USA) (Disc 1)`.
pub fn without_disc(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(open) = rest.find('(') {
        let Some(close) = rest[open..].find(')') else { break };
        let inner = rest[open + 1..open + close].trim();
        // `Disc 1`, `Disk B`, `Disc1` — but not `Discography`, and not `Disc 1 of 2`, which the
        // Kotlin pattern this mirrors (`Dis[ck]\s*\w+`) does not take either.
        let is_disc = inner.get(..4).is_some_and(|w| {
            let tail = &inner[4..];
            (w.eq_ignore_ascii_case("disc") || w.eq_ignore_ascii_case("disk"))
                && tail.starts_with(|c: char| c.is_whitespace() || c.is_ascii_digit())
                && !tail.trim().is_empty()
                && tail.trim().chars().all(char::is_alphanumeric)
        });
        if is_disc {
            out.push_str(rest[..open].trim_end());
        } else {
            out.push_str(&rest[..=open + close]);
        }
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    let trimmed = out.trim();
    if trimmed.is_empty() { name.to_string() } else { trimmed.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_history_tag_is_stripped_in_every_spelling_romm_writes() {
        assert_eq!(canonical("Golden Tactics (USA) [2026-06-29_13-48-43].srm"), "Golden Tactics (USA).srm");
        // The web player's: a space for the underscore, and milliseconds.
        assert_eq!(canonical("Golden Tactics (USA) [2026-06-29 13-48-43-123].srm"), "Golden Tactics (USA).srm");
        assert_eq!(canonical("Golden Tactics (USA) [2026-06-29_13-48-43.5].srm"), "Golden Tactics (USA).srm");
    }

    #[test]
    fn brackets_that_are_not_a_history_tag_are_part_of_the_name() {
        // Dump tags use brackets too, and they are the rom's own name.
        assert_eq!(canonical("Embers [!] (USA).srm"), "Embers [!] (USA).srm");
        assert_eq!(canonical("Game [2026-06-29].srm"), "Game [2026-06-29].srm");
        assert_eq!(canonical("Game [2026-06-29_13-48-43-1234].srm"), "Game [2026-06-29_13-48-43-1234].srm");
    }

    #[test]
    fn a_disc_tag_reduces_to_the_set_and_nothing_else_does() {
        assert_eq!(without_disc("Lantern Legend VII (USA) (Disc 1)"), "Lantern Legend VII (USA)");
        assert_eq!(without_disc("Policenauts (Japan) (Disk 2) (v1.1)"), "Policenauts (Japan) (v1.1)");
        assert_eq!(without_disc("Discworld (USA)"), "Discworld (USA)");
        assert_eq!(without_disc("Game (Discography)"), "Game (Discography)");
    }

}
