use storirelay_core::name_policy::{UnsafeName, collision_key};

#[test]
fn equivalent_unicode_spellings_share_a_key() {
    for (a, b) in [
        ("Résumé", "re\u{301}sume\u{301}"),
        ("Straße", "STRASSE"),
        ("ΟΣ", "ος"),
        ("Ｆｉｌｅ", "file"),
        ("ı", "I"),
        ("ﬃ", "ffi"),
        ("가", "\u{1100}\u{1161}"),
    ] {
        assert_eq!(collision_key(a), collision_key(b), "{a} / {b}");
        assert!(collision_key(a).is_ok());
    }
}

#[test]
fn accepts_distinct_international_names() {
    for name in [
        "日本語.txt",
        "नमस्ते.txt",
        "résumé.pdf",
        "文件",
        "📚.txt",
        "العربية",
    ] {
        assert!(collision_key(name).is_ok(), "{name}");
    }
    assert_ne!(collision_key("resume"), collision_key("résumé"));
    assert_ne!(collision_key("文件"), collision_key("文档"));
}

#[test]
fn rejects_ambiguous_unsafe_and_overlong_names() {
    for name in [
        "",
        ".",
        "..",
        "CON.txt",
        "ＣＯＮ.txt",
        "COM¹",
        "ＣＯＭ１.txt",
        "x／y",
        "x＼y",
        "x：y",
        "x．",
        "x\u{a0}",
        "file~1",
        "file～1",
        "a\u{202e}txt",
        "a\u{200b}",
        "a\u{fe0f}",
        &"a".repeat(256),
        &"é".repeat(86),
    ] {
        assert_eq!(collision_key(name), Err(UnsafeName), "{name}");
    }
    assert!(collision_key(&"a".repeat(255)).is_ok());
    assert!(collision_key(&"é".repeat(85)).is_ok());
}
