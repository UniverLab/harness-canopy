//! Hotkey letters for ready prompts.
//!
//! Each prompt offers the first free ASCII letter of its own name, scanned
//! from the first character to the last and lowercased. A letter already
//! taken by an earlier name is skipped, and `y`/`n` are never assigned
//! because an open hint tip consumes them before the menu sees them. Names
//! that keep no free letter get no hotkey.

/// Assign one hotkey letter per name, in set order.
///
/// Returns one entry per name: the first ASCII letter (lowercased) of that
/// name which no earlier name took and which is not `y` or `n`, or `None`
/// when every ASCII letter of the name is taken or reserved.
pub fn assign_hotkeys(names: &[&str]) -> Vec<Option<char>> {
    let mut taken = Vec::new();
    names
        .iter()
        .map(|name| {
            let mut found = None;
            for raw in name.chars() {
                if !raw.is_ascii_alphabetic() {
                    continue;
                }
                let letter = raw.to_ascii_lowercase();
                if letter == 'y' || letter == 'n' {
                    continue;
                }
                if taken.contains(&letter) {
                    continue;
                }
                found = Some(letter);
                break;
            }
            if let Some(letter) = found {
                taken.push(letter);
            }
            found
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_taken_letters_and_reserved_y_n() {
        let keys = assign_hotkeys(&[
            "context", "schedule", "save", "graph", "tutor", "recap", "handoff",
        ]);
        assert_eq!(
            keys,
            vec![
                Some('c'),
                Some('s'),
                Some('a'),
                Some('g'),
                Some('t'),
                Some('r'),
                Some('h')
            ]
        );
    }

    #[test]
    fn user_files_after_builtins_get_u_and_none() {
        let names = [
            "context", "schedule", "save", "graph", "tutor", "recap", "handoff", "status", "sync",
        ];
        let keys = assign_hotkeys(&names);
        assert_eq!(keys[7], Some('u'));
        assert_eq!(keys[8], None);
    }

    #[test]
    fn exhausted_or_reserved_names_get_none() {
        assert_eq!(assign_hotkeys(&["a", "any"]), vec![Some('a'), None]);
        let names = [
            "context", "schedule", "save", "graph", "tutor", "recap", "handoff", "yarn",
        ];
        assert_eq!(assign_hotkeys(&names)[7], None);
        assert_eq!(assign_hotkeys(&["zany"]), vec![Some('z')]);
    }
}
