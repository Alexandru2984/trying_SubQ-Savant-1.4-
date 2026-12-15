//! UTF-16 index conversion for native input methods.
//!
//! GPUI's `EntityInputHandler` reports ranges in UTF-16 code units, while
//! `TextInput` stores UTF-8 byte offsets. These helpers convert between the two
//! without ever returning a non-character-boundary byte index.

/// Number of UTF-16 code units in a string.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Convert a UTF-16 code-unit offset to a UTF-8 byte offset.
///
/// An offset inside a surrogate pair is clamped to the start of that character,
/// which is always a valid byte boundary.
pub fn byte_index_from_utf16(text: &str, utf16_offset: usize) -> usize {
    let mut remaining = utf16_offset;
    let mut byte = 0;
    for character in text.chars() {
        if remaining == 0 {
            break;
        }
        let units = character.len_utf16();
        if remaining < units {
            break;
        }
        remaining -= units;
        byte += character.len_utf8();
    }
    byte
}

/// Convert a UTF-8 byte offset to a UTF-16 code-unit offset, clamping to the
/// nearest preceding character boundary.
pub fn utf16_index_from_byte(text: &str, byte_offset: usize) -> usize {
    let mut end = byte_offset.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_and_romanian_diacritics() {
        assert_eq!(utf16_len("abc"), 3);
        assert_eq!(utf16_len("ăâîșț"), 5);
        assert_eq!(byte_index_from_utf16("ăâîșț", 3), "ăâî".len());
        assert_eq!(utf16_index_from_byte("ăâîșț", "ăâî".len()), 3);
    }

    #[test]
    fn surrogate_pairs_are_never_split() {
        let text = "a😀ș";
        assert_eq!(utf16_len(text), 4);
        // "a" is one unit, the emoji two, "ș" one.
        assert_eq!(byte_index_from_utf16(text, 1), 1);
        // Offset 2 is inside the emoji: clamp to its start.
        assert_eq!(byte_index_from_utf16(text, 2), 1);
        assert_eq!(byte_index_from_utf16(text, 3), 5);
        assert_eq!(byte_index_from_utf16(text, 4), text.len());
        assert_eq!(utf16_index_from_byte(text, 5), 3);
        // A byte offset inside a multi-byte character clamps backwards.
        assert_eq!(utf16_index_from_byte(text, 3), 1);
    }

    #[test]
    fn out_of_range_offsets_are_clamped() {
        assert_eq!(byte_index_from_utf16("abc", 99), 3);
        assert_eq!(byte_index_from_utf16("", 5), 0);
        assert_eq!(utf16_index_from_byte("abc", 99), 3);
        assert_eq!(utf16_index_from_byte("", 5), 0);
    }

    #[test]
    fn every_character_boundary_round_trips() {
        let text = "Hardware ăâîșț 😀 monitor";
        for (byte, _) in text.char_indices() {
            let utf16 = utf16_index_from_byte(text, byte);
            assert_eq!(byte_index_from_utf16(text, utf16), byte);
        }
        assert_eq!(byte_index_from_utf16(text, utf16_len(text)), text.len());
    }
}
