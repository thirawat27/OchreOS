//! Thai character classes and cluster shaping (mark placement without an
//! OpenType engine, using the glyph variants shipped in Noto Sans Thai).

/// Upper vowels (and nikhahit) that sit above the consonant.
pub fn is_upper_vowel(c: char) -> bool {
    matches!(c, '\u{0E31}' | '\u{0E34}'..='\u{0E37}' | '\u{0E47}' | '\u{0E4D}')
}

/// Tone marks and other top marks that stack above an upper vowel.
pub fn is_tone(c: char) -> bool {
    matches!(c, '\u{0E48}'..='\u{0E4C}' | '\u{0E4E}')
}

pub fn is_lower_vowel(c: char) -> bool {
    matches!(c, '\u{0E38}'..='\u{0E3A}')
}

/// Any zero-width combining mark.
pub fn is_mark(c: char) -> bool {
    is_upper_vowel(c) || is_tone(c) || is_lower_vowel(c)
}

/// Consonants with a tall stroke on the right (marks shift left).
pub fn is_ascender(c: char) -> bool {
    matches!(c, '\u{0E1B}' | '\u{0E1D}' | '\u{0E1F}' | '\u{0E2C}')
}

/// Consonants with a descender tail that clashes with lower vowels.
pub fn is_descender(c: char) -> bool {
    matches!(c, '\u{0E0E}' | '\u{0E0F}' | '\u{0E24}' | '\u{0E26}')
}

/// Consonants whose lower part is removed when a lower vowel follows (ญ ฐ).
pub fn is_removable_tail(c: char) -> bool {
    matches!(c, '\u{0E0D}' | '\u{0E10}')
}

/// Leading vowels: a line may not break right after them.
pub fn is_leading_vowel(c: char) -> bool {
    matches!(c, '\u{0E40}'..='\u{0E44}')
}

pub fn is_thai(c: char) -> bool {
    ('\u{0E00}'..='\u{0E7F}').contains(&c)
}

/// Which glyph variant of a character to use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Normal,
    /// Shifted left (`.narrow`), for marks over ป ฝ ฟ ฬ.
    Narrow,
    /// Raised tone / lowered lower vowel (`.small`).
    Small,
    /// Raised *and* shifted left: `.small` moved by the narrow offset.
    SmallNarrow,
    /// Base without its tail (`.less` for ญ ฐ, `.short` for ฎ ฏ ฤ ฦ).
    Less,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shaped {
    pub ch: char,
    pub variant: Variant,
    /// True for zero-advance marks.
    pub mark: bool,
    /// Byte offset of the source character.
    pub byte: usize,
}

/// Shape a run of text: decompose SARA AM and choose variants per cluster.
pub fn shape(text: &str, out: &mut alloc::vec::Vec<Shaped>) {
    let idx: alloc::vec::Vec<(usize, char)> = text.char_indices().collect();
    let chars: alloc::vec::Vec<char> = idx.iter().map(|x| x.1).collect();
    let mut i = 0;
    while i < chars.len() {
        let base = chars[i];
        if is_mark(base) || base == '\u{0E33}' {
            // Stray mark or SARA AM without consonant.
            if base == '\u{0E33}' {
                out.push(Shaped { ch: '\u{0E4D}', variant: Variant::Normal, mark: true, byte: idx[i].0 });
                out.push(Shaped { ch: '\u{0E32}', variant: Variant::Normal, mark: false, byte: idx[i].0 });
            } else {
                out.push(Shaped { ch: base, variant: Variant::Normal, mark: true, byte: idx[i].0 });
            }
            i += 1;
            continue;
        }
        // Collect the marks belonging to this base (plus a trailing SARA AM).
        let mut j = i + 1;
        while j < chars.len() && is_mark(chars[j]) {
            j += 1;
        }
        let sara_am = j < chars.len() && chars[j] == '\u{0E33}' && is_thai(base);
        let marks = &chars[i + 1..j];
        let has_upper = marks.iter().any(|&m| is_upper_vowel(m)) || sara_am;
        let has_lower = marks.iter().any(|&m| is_lower_vowel(m));
        let asc = is_ascender(base);
        let desc = is_descender(base);
        let base_variant = if has_lower && (is_removable_tail(base) || desc) { Variant::Less } else { Variant::Normal };
        out.push(Shaped { ch: base, variant: base_variant, mark: false, byte: idx[i].0 });
        // Nikhahit of SARA AM comes first, so tones that precede ำ are raised.
        if sara_am {
            out.push(Shaped { ch: '\u{0E4D}', variant: if asc { Variant::Narrow } else { Variant::Normal }, mark: true, byte: idx[j].0 });
        }
        for (k, &m) in marks.iter().enumerate() {
            let v = if is_upper_vowel(m) {
                if asc { Variant::Narrow } else { Variant::Normal }
            } else if is_tone(m) {
                match (has_upper, asc) {
                    (true, true) => Variant::SmallNarrow,
                    (true, false) => Variant::Small,
                    (false, true) => Variant::Narrow,
                    (false, false) => Variant::Normal,
                }
            } else if desc {
                Variant::Small
            } else {
                Variant::Normal
            };
            out.push(Shaped { ch: m, variant: v, mark: true, byte: idx[i + 1 + k].0 });
        }
        if sara_am {
            out.push(Shaped { ch: '\u{0E32}', variant: Variant::Normal, mark: false, byte: idx[j].0 });
            j += 1;
        }
        i = j;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn sh(s: &str) -> Vec<(char, Variant)> {
        let mut v = Vec::new();
        shape(s, &mut v);
        v.into_iter().map(|x| (x.ch, x.variant)).collect()
    }

    #[test]
    fn pii_tone_raised_and_shifted() {
        // ปี่ : ascender + upper vowel + tone
        assert_eq!(sh("ปี่"), [('ป', Variant::Normal), ('ี', Variant::Narrow), ('่', Variant::SmallNarrow)]);
    }
    #[test]
    fn faai_tone_shifted() {
        // ฝ้าย
        assert_eq!(sh("ฝ้าย")[1], ('้', Variant::Narrow));
    }
    #[test]
    fn nam_decomposes_sara_am() {
        // น้ำ -> น ํ ้(raised) า
        assert_eq!(sh("น้ำ"), [('น', Variant::Normal), ('ํ', Variant::Normal), ('้', Variant::Small), ('า', Variant::Normal)]);
    }
    #[test]
    fn katanyu_removes_tail() {
        // กตัญญู : last ญ followed by ู loses its tail
        let v = sh("กตัญญู");
        assert_eq!(v[4], ('ญ', Variant::Less));
        assert_eq!(v[3], ('ญ', Variant::Normal));
    }
    #[test]
    fn descender_lowers_vowel() {
        assert_eq!(sh("ฎุ")[1], ('ุ', Variant::Small));
    }
}
