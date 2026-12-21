//! How output is laid out and worded: tables, counts and lists cut short.

pub fn print_table<const N: usize>(headers: [&str; N], rows: &[[String; N]]) {
    let widths: [usize; N] = std::array::from_fn(|column| {
        rows.iter()
            .map(|row| row[column].len())
            .chain([headers[column].len()])
            .max()
            .unwrap_or(0)
    });
    let print_row = |cells: [&str; N]| {
        let padded: Vec<String> = cells
            .iter()
            .zip(widths)
            .map(|(cell, width)| format!("{cell:width$}"))
            .collect();
        println!("{}", padded.join("  ").trim_end());
    };
    print_row(headers);
    for row in rows {
        print_row(row.each_ref().map(String::as_str));
    }
}

/// "1 file", "3 files".
pub fn counted(count: usize, noun: &str) -> String {
    counted_as(count, noun, &format!("{noun}s"))
}

/// "1 extra local branch", "3 extra local branches".
pub fn counted_as(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// "backend", "backend and frontend", "backend, frontend and web".
pub fn names(repos: &[&str]) -> String {
    match repos {
        [] => String::new(),
        [only] => only.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

const SHOWN: usize = 3;

/// The first few of `items`, and how many more there are.
pub fn listed(items: impl IntoIterator<Item = String>) -> String {
    let items: Vec<String> = items.into_iter().collect();
    let shown = items[..items.len().min(SHOWN)].join(", ");
    match items.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_agree_with_their_nouns() {
        assert_eq!(counted(1, "file"), "1 file");
        assert_eq!(counted(0, "file"), "0 files");
        assert_eq!(counted_as(2, "branch", "branches"), "2 branches");
    }

    #[test]
    fn repos_are_named_as_a_person_would() {
        assert_eq!(names(&["a"]), "a");
        assert_eq!(names(&["a", "b"]), "a and b");
        assert_eq!(names(&["a", "b", "c"]), "a, b and c");
    }

    #[test]
    fn long_lists_are_cut_short() {
        let places = |count: usize| (1..=count).map(|line| format!("a.rs:{line}"));
        assert_eq!(listed(places(0)), "");
        assert_eq!(listed(places(2)), "a.rs:1, a.rs:2");
        assert_eq!(listed(places(5)), "a.rs:1, a.rs:2, a.rs:3 and 2 more");
    }
}
