//! **Which approval a delegated line asks to act within**, read off its argument page.
//!
//! Name: provisional, the lane of milestone 1156 (the grant contract release review),
//! 2026-12-03 (UTC). The module takes its one item's name.

use moho_abi::program_argument::{ArgumentPage, PAGE_BYTES};

/// **The approval a delegated line asks to act within** (a scripted install is granted only
/// what the owner's approval file allows): the word after `--within` on the argument page. The name
/// is one component of a store path, so it is `None` when the line says no `--within` and when the
/// name:
///
/// - is empty, or longer than thirty-two bytes, which is the store's component bound;
/// - holds a space, a slash (`/`) or a NUL (null) byte;
/// - is exactly `.` or `..`.
///
/// It is `None` too when `page` is not one whole argument page.
///
/// The progenitor reads this when it places the installer endpoint, and the badge
/// carries the approval the name is stored under; `jig` reads its own copy of the same words to
/// know that its check is the progenitor's.
///
/// ```
/// use moho_abi::program_argument::{PAGE_BYTES, PageBuilder};
/// use program_table::delegated_identity;
/// let mut page = [0u8; PAGE_BYTES];
/// let mut builder = PageBuilder::new(&mut page);
/// for word in ["jig", "install", "--within", "lab-runner", "greeting"] {
///     builder.push(word.as_bytes()).unwrap();
/// }
/// builder.finish().unwrap();
/// assert_eq!(delegated_identity(&page), Some(&b"lab-runner"[..]));
/// ```
///
/// Name: provisional, the lane of milestone 1156, 2026-12-03 (UTC); it is the name the function had in
/// the crate it moved from.
pub fn delegated_identity(page: &[u8]) -> Option<&[u8]> {
    let page: &[u8; PAGE_BYTES] = page.try_into().ok()?;
    let mut words = ArgumentPage::parse(page).ok()?.iter().skip(1);
    words.find(|&word| word == b"--within")?;
    words.next().filter(|name| is_one_component_name(name))
}

/// Whether `name` may stand as one component of a store path: at most thirty-two bytes, neither
/// empty nor `.` nor `..`, and holding no space, slash or NUL byte.
fn is_one_component_name(name: &[u8]) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name != b"."
        && name != b".."
        && !name.iter().any(|&byte| matches!(byte, b' ' | b'/' | 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(words: &[&[u8]]) -> [u8; PAGE_BYTES] {
        let mut page = [0u8; PAGE_BYTES];
        let mut builder = moho_abi::program_argument::PageBuilder::new(&mut page);
        for word in words {
            builder.push(word).unwrap();
        }
        builder.finish().unwrap();
        page
    }

    /// **The approval a line acts within is a store name**: the word after `--within`, at most the
    /// store's thirty-two byte component, so thirty-two is a name and thirty-three is refused
    /// whole; a line that says no `--within` names none, and neither does one it ends.
    #[test]
    fn a_delegated_line_names_an_approval_of_at_most_thirty_two_bytes() {
        let at_the_bound = [b'n'; 32];
        let past_it = [b'n'; 33];
        for (words, name) in [
            (
                &[
                    &b"jig"[..],
                    b"install",
                    b"--within",
                    b"lab-runner",
                    b"greeting",
                ][..],
                Some(&b"lab-runner"[..]),
            ),
            (
                &[b"jig", b"install", b"--within", &at_the_bound],
                Some(&at_the_bound),
            ),
            (&[b"jig", b"install", b"--within", &past_it], None),
            (&[b"jig", b"install", b"greeting"], None),
            (&[b"jig", b"install", b"--within"], None),
            (&[b"--within", b"lab-runner"], None),
        ] {
            assert_eq!(delegated_identity(&page(words)), name, "{words:?}");
        }
        assert_eq!(delegated_identity(&[]), None);
    }

    /// **An approval name is one store path component**: a name that is empty, holds a space, a
    /// slash or a NUL byte, or is exactly `.` or `..`, is refused. A name that only starts with a
    /// dot, or holds two dots among other bytes, is a name.
    #[test]
    fn an_approval_name_that_is_not_one_component_is_refused() {
        let named = |name: &[u8]| {
            let page = page(&[b"jig", b"install", b"--within", name]);
            delegated_identity(&page).map(<[u8]>::to_vec)
        };
        for refused in [
            &b""[..],
            b"a b",
            b"/",
            b"a/b",
            b"lab-runner/",
            b"/lab-runner",
            b"\0",
            b"a\0b",
            b"lab-runner\0",
            b".",
            b"..",
        ] {
            assert_eq!(named(refused), None, "{refused:?}");
        }
        for accepted in [
            &b"lab-runner"[..],
            b".hidden",
            b"...",
            b"a..b",
            b"..a",
            b"a.",
        ] {
            assert_eq!(named(accepted).as_deref(), Some(accepted), "{accepted:?}");
        }
    }
}
