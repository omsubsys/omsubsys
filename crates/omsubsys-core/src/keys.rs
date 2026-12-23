//! Character to X11 keysym mapping shared by platform input layers.

pub fn keysym(s: &str) -> Option<u32> {
    let mut chars = s.chars();
    let c = chars.next()? as u32;
    if chars.next().is_some() {
        return None;
    }
    Some(match c {
        8 | 127 => 0xff08,
        9 => 0xff09,
        3 | 13 => 0xff0d,
        27 => 0xff1b,
        0xf700 => 0xff52,
        0xf701 => 0xff54,
        0xf702 => 0xff51,
        0xf703 => 0xff53,
        0xf704..=0xf70f => 0xffbe + (c - 0xf704),
        0xf728 => 0xffff,
        0xf729 => 0xff50,
        0xf72b => 0xff57,
        0xf72c => 0xff55,
        0xf72d => 0xff56,
        32..=126 | 160..=255 => c,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_characters_and_navigation_to_x_keysyms() {
        assert_eq!(keysym("a"), Some(97));
        assert_eq!(keysym("\u{f702}"), Some(0xff51));
        assert_eq!(keysym("ab"), None);
    }
}
