//! Conservative portable destination-name comparison. Never rewrite a source path.

use caseless::Caseless;
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnsafeName;

// Reject selected invisible formatting, bidi and variation characters that
// can be ignored by a filesystem or obscure the reviewed name. This policy
// intentionally rejects some valid names; it is not a full Unicode spoof check.
fn ambiguous(c: char) -> bool {
    matches!(c,
        '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}'..='\u{1160}'
        | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
        | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}'
        | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Validate the original spelling and its compatibility/caseless comparison
/// form. This key is only for conservative sibling collision checks, never
/// a path or a replacement name. Native exclusive creation is the final guard;
/// Unicode tables and filesystem equivalence rules can differ.
pub fn collision_key(name: &str) -> Result<String, UnsafeName> {
    if name.len() > 255
        || name.encode_utf16().count() > 255
        || !crate::portable_segment(name)
        || name.contains('~')
        || name.chars().any(ambiguous)
        || name.nfd().map(char::len_utf8).sum::<usize>() > 255
    {
        return Err(UnsafeName);
    }
    // Compatibility normalization and full default case folding catch
    // composed/decomposed forms, width variants and multi-character folds.
    // Uppercase then fold again conservatively catches extra simple uppercase
    // equivalences (for example dotless i) used by some filesystems.
    let key: String = name
        .nfkc()
        .default_case_fold()
        .flat_map(char::to_uppercase)
        .default_case_fold()
        .nfkc()
        .collect();
    if !crate::portable_segment(&key) || key.contains('~') || key.chars().any(ambiguous) {
        return Err(UnsafeName);
    }
    Ok(key)
}
