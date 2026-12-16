use lilt_core::{LyricLine, LyricWord, LyricsMode, Settings};
use lilt_lyrics::{
    apply_lyrics_mode, build_frame_snapshot, build_lyrics, contrast_ratio, desktop_lyric_at,
    desktop_lyric_wake_ms, desktop_lyric_word_color, desktop_lyrics_palette,
    desktop_lyrics_translation, has_qrc, is_credit, is_instrumental, line_index_at,
    make_layout_cache_key, parse_desktop_lyrics_color, parse_qrc, set_desktop_lyrics_enabled,
    set_lyrics_enabled, set_lyrics_mode, set_taskbar_lyrics_enabled, spread_words,
    taskbar_cover_geometry, taskbar_lyric_at, taskbar_lyric_draw_x, taskbar_lyric_offset,
    taskbar_lyrics_cover_placement, taskbar_lyrics_free_space, taskbar_lyrics_placement_space,
    taskbar_lyrics_translation, taskbar_single_line, word_progress, ArgbColor, BoundedLayoutCache,
    LyricLanguageCache, LyricTransitionState, LyricTranslationPolicyCache, SnapshotConfig,
    TaskbarInterval, TaskbarLyricsPlacement, TextAlignment, TextLayoutKey, WordPartitionKey,
    DESKTOP_LYRICS_FADE_MS, DESKTOP_LYRICS_REST_ALPHA, DESKTOP_LYRICS_ROW_FADE_MS,
    DESKTOP_LYRICS_SUNG_ALPHA, LYRIC_LAYOUT_CACHE_LIMIT,
};
use tempfile::tempdir;

#[test]
fn test_is_instrumental() {
    let cases = [
        ("[00:00:00]此歌曲为没有填词的纯音乐，请您欣赏", true),
        ("", false),
        ("[00:01]那个样子", false),
    ];
    for (lrc, want) in cases {
        assert_eq!(is_instrumental(lrc), want, "instrumental({lrc:?})");
        if want {
            assert!(
                build_lyrics(lrc, "", "").is_empty(),
                "instrumental marker became a sung lyric"
            );
        }
    }
}

#[test]
fn test_parse_lrc() {
    let lines = build_lyrics(
        "[00:01.000] 作词 : 某人\n[00:30.54]故事的小黄花\n[00:34.165][01:10.1]从出生那年就飘着\n[00:40.00]\n",
        "[00:30.54]The little yellow flower\n",
        "",
    );
    assert_eq!(lines.len(), 4, "got lines: {lines:?}");
    assert_eq!(lines[1].at_ms, 30_540);
    assert_eq!(lines[1].translation, "The little yellow flower");
    assert_eq!(lines[3].at_ms, 70_100);
    assert_eq!(lines[3].text, "从出生那年就飘着");
    assert_eq!(line_index_at(&lines, 33_000), Some(1));
    assert_eq!(line_index_at(&lines, 0), None);
}

#[test]
fn test_parse_yrc() {
    let yrc = concat!(
        r#"{"t":0,"c":[{"tx":"作词: "},{"tx":"某人"}]}"#,
        "\n",
        "[13010,4780](13010,660,0)从(13670,670,0)不(14340,30,0) (14370,480,0)主\n",
        "[17790,1770](17790,170,0)I(17960,450,0) (18410,290,0)love"
    );
    let lines = build_lyrics("", "[00:13.00]Never\n[00:17.80]我爱", yrc);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].timed);
    let l = &lines[0];
    assert_eq!(l.text, "从不 主");
    assert_eq!(l.at_ms, 13_010);
    assert_eq!(l.end_ms, 17_790);
    assert_eq!(l.words.len(), 3);
    assert_eq!(l.words[1].text, "不 ");
    assert_eq!(l.words[2].start_ms, 14_370);
    assert_eq!(l.translation, "Never");
    assert_eq!(lines[1].translation, "我爱");
}

#[test]
fn test_spread_words() {
    let w = spread_words("我爱 you all", 0, 10_000);
    let got: Vec<&str> = w.iter().map(|x| x.text.as_str()).collect();
    assert_eq!(got, vec!["我", "爱", "you ", "all"]);
    assert_eq!(w[0].start_ms, 0);
    assert!(w[3].end_ms <= 10_000);
    assert_eq!(w[1].start_ms, w[0].end_ms);
}

#[test]
fn test_is_credit() {
    let cases = [
        ("作词 : 林夕", true),
        ("作曲：陈小霞", true),
        ("编曲: 藤田淳平(Elements)", true),
        ("Producer: 周杰伦", true),
        ("我说：你好", false),
        ("时间：是一把刀", false),
        ("悴んだ心 ふるえる眼差し", false),
        ("词：方文山", true),
        ("曲终人散：空余叹", false),
    ];
    for (text, want) in cases {
        assert_eq!(is_credit(text), want, "is_credit({text:?})");
    }
}

#[test]
fn test_build_qrc_word_times() {
    let qrc = r#"<?xml version="1.0" encoding="utf-8"?>
<QrcInfos><LyricInfo><Lyric_1 LyricType="1" LyricContent="[ti:测试]
[offset:0]
[29264,3446]甲(29264,390)乙(29654,392)丙(30046,448)丁(30494,922)戊(31416,374)己(31790,504)
[32710,3537]下一句(32710,3537)
"/></LyricInfo></QrcInfos>"#;
    assert!(has_qrc(qrc));
    let lines = build_lyrics(
        "[00:30.00]旧逐行时间",
        "[00:29.26]第一句译文\n[00:32.71]第二句译文",
        qrc,
    );
    assert_eq!(lines.len(), 2);
    let l = &lines[0];
    assert!(l.timed);
    assert_eq!(l.at_ms, 29_264);
    assert_eq!(l.end_ms, 32_710);
    assert_eq!(l.text, "甲乙丙丁戊己");
    assert_eq!(l.words.len(), 6);
    assert_eq!(l.words[3].start_ms, 30_494);
    assert_eq!(l.words[3].end_ms, 31_416);
    assert_eq!(l.translation, "第一句译文");
    assert_eq!(lines[1].translation, "第二句译文");
    assert_eq!(line_index_at(&lines, 29_263), None);
    assert_eq!(line_index_at(&lines, 32_710), Some(1));
}

#[test]
fn test_parse_qrc_text() {
    let content = concat!(
        "[5000,200]末(5000,200)\n",
        "[0,1000](0,1000)\n",
        "[1000,3500]I(1000,200) (1200,100)&amp;(1300,300) (1600,100)((1700,100)you(1800,1200))(3000,100)(3200,100)！(3300,200)"
    );
    let wrapped = format!(r#"<Lyric_1 LyricType="1" LyricContent="{content}"/>"#);
    let lines = parse_qrc(&wrapped);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].text, "I & (you)！");
    assert_eq!(lines[0].words.len(), 8);
    assert_eq!(lines[0].words[1].text, " ");
    assert_eq!(lines[0].words[1].start_ms, 1200);
    assert_eq!(lines[0].words[1].end_ms, 1300);
    assert_eq!(lines[0].words[5].text, "you");
    assert_eq!(lines[0].words[5].start_ms, 1800);
    assert_eq!(lines[0].words[5].end_ms, 3000);
    assert_eq!(lines[0].end_ms, 4500);

    let plain = parse_qrc("[1000,400]原始(1000,400)");
    assert_eq!(plain.len(), 1);
    assert_eq!(plain[0].text, "原始");
}

#[test]
fn test_build_qrc_embedded_quotes() {
    let content = concat!(
        "[0,100]测试歌曲(0,100)\n",
        "[100,400]词：作者 \"(100,100)alias\"(200,100) 姓氏(300,200)\n",
        "[1000,500]第一句(1000,200)歌词(1200,300)\n",
        "[2000,600]保留 &quot;/&gt; 与 &amp;(2000,600)"
    );
    for ending in ["\"/>", "\" \r\n/>"] {
        let qrc = format!(
            "<QrcInfos><LyricInfo><Lyric_1 LyricType=\"1\" LyricContent=\"{content}{ending}\n<Lyric_2 LyricType=\"2\" LyricContent=\"[9000,500]其他歌词块(9000,500)\"/>\n</LyricInfo></QrcInfos>"
        );
        let lines = build_lyrics("[00:01.00]普通歌词备用", "[00:01.00]译文", &qrc);
        assert_eq!(lines.len(), 4, "ending={ending:?}");
        assert_eq!(lines[1].text, r#"词：作者 "alias" 姓氏"#);
        assert_eq!(lines[2].text, "第一句歌词");
        assert_eq!(lines[3].text, r#"保留 "/> 与 &"#);
        assert!(lines[2].timed);
        assert_eq!(lines[2].at_ms, 1000);
        assert_eq!(lines[2].translation, "译文");
        assert_eq!(lines[2].words.len(), 2);
        assert_eq!(lines[2].words[1].start_ms, 1200);
        assert_eq!(lines[2].words[1].end_ms, 1500);
    }
}

#[test]
fn test_build_qrc_fallback() {
    for qrc in [
        "",
        "not QRC",
        "[1000,500]没有字时间",
        "[1000,500]甲(1000,500)残缺尾部",
    ] {
        let lines = build_lyrics("[00:01.00]备用歌词\n[00:08.00]下一句", "", qrc);
        assert_eq!(lines.len(), 2, "qrc={qrc:?}");
        assert!(!lines[0].timed);
        assert_eq!(lines[0].at_ms, 1000);
        assert_eq!(lines[0].text, "备用歌词");
    }
    assert!(parse_qrc("[00:01.00]只有逐行歌词").is_empty());
    assert!(!has_qrc("[00:01.00]只有逐行歌词"));
    assert!(build_lyrics("[00:00:00]此歌曲为没有填词的纯音乐，请您欣赏", "", "").is_empty());
}

#[test]
fn test_word_progress() {
    let cases = [
        (1000, 3000, 500, 0.0f32),
        (1000, 3000, 1000, 0.0),
        (1000, 3000, 2000, 0.5),
        (1000, 3000, 4000, 1.0),
        (1000, 3000, 1500, 0.25),
        (1000, 1020, 1010, 0.5),
        (1000, 1000, 999, 0.0),
        (1000, 1000, 1000, 1.0),
    ];
    for (start_ms, end_ms, pos, want) in cases {
        let w = LyricWord {
            text: String::new(),
            start_ms,
            end_ms,
        };
        let got = word_progress(&w, pos);
        assert!((got - want).abs() <= 1e-6, "got={got}, want={want}");
    }
}

#[test]
fn test_lyrics_mode_settings_migration() {
    let cases = [
        (
            "old-desktop",
            r#"{"desktopLyrics":true}"#,
            "desktop",
            true,
            false,
        ),
        (
            "old-taskbar",
            r#"{"taskbarLyrics":true}"#,
            "taskbar",
            false,
            true,
        ),
        (
            "old-both",
            r#"{"desktopLyrics":true,"taskbarLyrics":true}"#,
            "taskbar",
            false,
            true,
        ),
        (
            "explicit-desktop",
            r#"{"lyricsMode":"desktop","taskbarLyrics":true}"#,
            "desktop",
            true,
            false,
        ),
        (
            "explicit-taskbar",
            r#"{"lyricsMode":"taskbar","desktopLyrics":true}"#,
            "taskbar",
            false,
            true,
        ),
        (
            "disabled-taskbar",
            r#"{"lyricsMode":"taskbar"}"#,
            "taskbar",
            false,
            false,
        ),
        (
            "invalid-mode",
            r#"{"lyricsMode":"invalid","taskbarLyrics":true}"#,
            "desktop",
            true,
            false,
        ),
    ];
    let dir = tempdir().unwrap();
    for (name, encoded, mode, desktop, taskbar) in cases {
        let mut s: Settings = serde_json::from_str(encoded).unwrap();
        s.normalize_lyrics();
        assert_eq!(s.lyrics_mode, mode, "{name}");
        assert_eq!(s.effective_lyrics_mode().as_str(), mode, "{name}");
        assert_eq!(s.desktop_lyrics, desktop, "{name}");
        assert_eq!(s.taskbar_lyrics, taskbar, "{name}");
        assert_eq!(s.lyrics_enabled(), desktop || taskbar, "{name}");

        let path = dir.path().join(format!("{name}.json"));
        s.save_to_file(&path).unwrap();
        let restored = Settings::load_from_file(&path).unwrap();
        assert_eq!(restored.lyrics_mode, mode, "{name} reload");
        assert_eq!(restored.desktop_lyrics, desktop, "{name} reload");
        assert_eq!(restored.taskbar_lyrics, taskbar, "{name} reload");
    }
}

#[test]
fn test_lyrics_mode_owner_controls_and_reject_unavailable() {
    let mut s = Settings::default();
    set_desktop_lyrics_enabled(&mut s, true, true, true);
    set_taskbar_lyrics_enabled(&mut s, true, true, true);
    assert!(!s.desktop_lyrics);
    assert!(s.taskbar_lyrics);
    assert_eq!(s.effective_lyrics_mode(), LyricsMode::Taskbar);

    set_desktop_lyrics_enabled(&mut s, false, true, true);
    assert!(
        s.taskbar_lyrics,
        "closing inactive desktop lyrics disabled taskbar"
    );

    set_desktop_lyrics_enabled(&mut s, true, true, true);
    assert!(s.desktop_lyrics);
    assert!(!s.taskbar_lyrics);
    assert_eq!(s.effective_lyrics_mode(), LyricsMode::Desktop);

    set_taskbar_lyrics_enabled(&mut s, false, true, true);
    assert!(s.desktop_lyrics);

    set_lyrics_enabled(&mut s, false, true, true);
    assert!(!s.lyrics_enabled());
    assert_eq!(s.effective_lyrics_mode(), LyricsMode::Desktop);

    set_lyrics_enabled(&mut s, true, true, true);
    assert!(s.desktop_lyrics);
    assert!(!s.taskbar_lyrics);

    // Reject unavailable modes
    set_lyrics_mode(&mut s, "invalid", true, true);
    assert!(s.desktop_lyrics);
    assert_eq!(s.effective_lyrics_mode(), LyricsMode::Desktop);

    set_lyrics_mode(&mut s, "taskbar", true, false);
    assert!(s.desktop_lyrics);
    assert_eq!(s.effective_lyrics_mode(), LyricsMode::Desktop);

    let mut desktop_only = Settings::default();
    apply_lyrics_mode(&mut desktop_only, LyricsMode::Taskbar, true, true, false);
    assert!(!desktop_only.taskbar_lyrics);
}

#[test]
fn test_layout_cache_inputs_and_bounded_eviction() {
    let key = TextLayoutKey::new(
        "Stay with me",
        "sans-serif",
        32.0,
        700,
        1.3,
        96,
        300,
        TextAlignment::Center,
    );
    let mut cache: BoundedLayoutCache<TextLayoutKey, u64> = BoundedLayoutCache::new();
    let mut next_id = 1u64;
    let initial = *cache.get_or_insert_with(key.clone(), |_| {
        let id = next_id;
        next_id += 1;
        id
    });

    let variants = [
        {
            let mut k = key.clone();
            k.text = "Through the night".into();
            k.cache_key = make_layout_cache_key(&k.font_family, 32.0, 96, 300, &k.text);
            k
        },
        {
            let mut k = key.clone();
            k.font_family = "serif".into();
            k.cache_key = make_layout_cache_key(&k.font_family, 32.0, 96, 300, &k.text);
            k
        },
        {
            let mut k = key.clone();
            k.cache_key = make_layout_cache_key(&k.font_family, 40.0, 96, 300, &k.text);
            k
        },
        {
            let mut k = key.clone();
            k.cache_key = make_layout_cache_key(&k.font_family, 32.0, 144, 300, &k.text);
            k
        },
        {
            let mut k = key.clone();
            k.cache_key = make_layout_cache_key(&k.font_family, 32.0, 96, 150, &k.text);
            k
        },
        {
            let mut k = key.clone();
            k.align = TextAlignment::Start;
            k
        },
    ];

    for variant in variants {
        let id = *cache.get_or_insert_with(variant.clone(), |_| {
            let id = next_id;
            next_id += 1;
            id
        });
        assert_ne!(id, initial);
        let again = *cache.get_or_insert_with(variant, |_| unreachable!());
        assert_eq!(again, id);
    }
    let returned = *cache.get_or_insert_with(key.clone(), |_| unreachable!());
    assert_eq!(returned, initial);

    // Bounded eviction test
    let mut bounded: BoundedLayoutCache<TextLayoutKey, u64> = BoundedLayoutCache::new();
    let first_key = TextLayoutKey::new("first", "", 16.0, 400, 1.0, 96, 0, TextAlignment::Start);
    bounded.get_or_insert_with(first_key.clone(), |_| 1);
    let hot_key = TextLayoutKey::new("current", "", 16.0, 400, 1.0, 96, 0, TextAlignment::Start);
    let hot_val = *bounded.get_or_insert_with(hot_key.clone(), |_| 2);
    for i in 0..(LYRIC_LAYOUT_CACHE_LIMIT * 3) {
        let next_key = TextLayoutKey::new(
            i.to_string(),
            "",
            16.0,
            400,
            1.0,
            96,
            0,
            TextAlignment::Start,
        );
        bounded.get_or_insert_with(next_key, |_| 100 + i as u64);
        assert_eq!(
            *bounded.get_or_insert_with(hot_key.clone(), |_| 9999),
            hot_val
        );
    }
    assert_eq!(bounded.len(), LYRIC_LAYOUT_CACHE_LIMIT);
    assert!(!bounded.contains_key(&first_key));
}

#[test]
fn test_word_partition_cache_invalidation() {
    let p1 = WordPartitionKey::from_words(["of", "fice"], "sans-serif", 32.0, 96, 300, false);
    let p2 = WordPartitionKey::from_words(["off", "ice"], "sans-serif", 32.0, 96, 300, false);
    let p2_chorus =
        WordPartitionKey::from_words(["off", "ice"], "sans-serif", 32.0, 96, 300, false);
    assert_ne!(p1, p2);
    assert_eq!(p2, p2_chorus);
}

#[test]
fn test_language_and_translation_policy_publication() {
    let chinese = vec![LyricLine {
        text: "我们".into(),
        ..Default::default()
    }];
    let japanese = vec![LyricLine {
        text: "かな".into(),
        translation: "我们".into(),
        ..Default::default()
    }];

    for policy in [desktop_lyrics_translation, taskbar_lyrics_translation] {
        let mut cache = LyricTranslationPolicyCache::default();
        assert!(!cache.get(&chinese, policy));
        assert!(cache.get(&japanese, policy));
        assert_eq!(cache.lang(), "ja");
        assert!(!cache.get(&chinese, policy));
        assert_eq!(cache.lang(), "");
    }

    let mut lang_cache = LyricLanguageCache::default();
    assert_eq!(lang_cache.get(&chinese), "");
    assert_eq!(lang_cache.get(&japanese), "ja");
    assert_eq!(lang_cache.get(&[]), "");
}

#[test]
fn test_desktop_lyrics_color_parsing_and_progress() {
    for invalid in ["", "#bad", "#gg1122", "#1122334455", "#1122334"] {
        assert_eq!(parse_desktop_lyrics_color(invalid), ArgbColor::PAPER);
    }
    assert_eq!(
        parse_desktop_lyrics_color("#9Ab8D6"),
        ArgbColor::rgb(0x9a, 0xb8, 0xd6)
    );
    assert_eq!(
        parse_desktop_lyrics_color("  9ab8d680  "),
        ArgbColor::rgba(0x9a, 0xb8, 0xd6, 0x80)
    );

    let white_sung = ArgbColor::PAPER.with_alpha(DESKTOP_LYRICS_SUNG_ALPHA);
    for hex in ["#b1f1cb", "#314159"] {
        let color = parse_desktop_lyrics_color(hex);
        let c0 = desktop_lyric_word_color(color, 0.0);
        let c_mid = desktop_lyric_word_color(color, 0.5);
        let c1 = desktop_lyric_word_color(color, 1.0);
        assert_eq!(c0.a, white_sung.a);
        assert_eq!(c_mid.a, white_sung.a);
        assert_eq!(c1, color.with_alpha(DESKTOP_LYRICS_SUNG_ALPHA));
        assert_eq!(c0, white_sung);
        assert!(c_mid.r > color.r && c_mid.r < 255);
    }

    assert_eq!(
        desktop_lyric_word_color(ArgbColor::PAPER, 0.0),
        ArgbColor::PAPER.with_alpha(DESKTOP_LYRICS_REST_ALPHA)
    );
    assert_eq!(desktop_lyric_word_color(ArgbColor::PAPER, 1.0), white_sung);

    // Zero-opacity hides complete layer
    let zero_palette = desktop_lyrics_palette("#b1f1cb00", true);
    assert_eq!(zero_palette.highlight_argb >> 24, 0);
    assert_eq!(zero_palette.base_argb >> 24, 0);
    assert_eq!(zero_palette.secondary_argb >> 24, 0);
    assert_eq!(zero_palette.shadow_argb >> 24, 0);

    // Contrast-aware shadow switches to light halo for dark custom colors
    let dark_palette = desktop_lyrics_palette("#101010", true);
    let hl = ArgbColor::from_argb(dark_palette.highlight_argb).opaque();
    let sh = ArgbColor::from_argb(dark_palette.shadow_argb).opaque();
    assert!(contrast_ratio(hl, sh) > 10.0);
}

#[test]
fn test_desktop_lyric_timeline_and_wake_scheduling() {
    let lines = build_lyrics(
        "",
        "[00:01]译文",
        "[1000,2000]一(1000,1000)二(2000,1000)\n[8000,2000]三(8000,2000)",
    );
    for (pos, text, idx, next) in [
        (0u64, "", None, Some(1000u64)),
        (1000, "一二", Some(0), Some(7000)),
        (3000, "一二", Some(0), Some(5000)),
        (8000, "三", Some(1), None),
        (10_000, "三", Some(1), None),
        (2000, "一二", Some(0), Some(6000)),
    ] {
        let got = desktop_lyric_at(&lines, true, pos, false);
        assert_eq!(got.text, text, "pos={pos}");
        assert_eq!(got.index, idx, "pos={pos}");
        assert_eq!(got.next_in_ms, next, "pos={pos}");
    }
    let unloaded = desktop_lyric_at(&lines, false, 1000, false);
    assert!(unloaded.index.is_none());
    assert_ne!(unloaded.text, lines[0].text);
    assert!(desktop_lyric_at(&[], true, 0, false).index.is_none());

    // Word scheduling
    let mut line = LyricLine {
        at_ms: 1000,
        end_ms: 8000,
        text: "慢唱".into(),
        timed: true,
        words: vec![
            LyricWord {
                text: "慢".into(),
                start_ms: 1000,
                end_ms: 3000,
            },
            LyricWord {
                text: "唱".into(),
                start_ms: 5000,
                end_ms: 8000,
            },
        ],
        ..Default::default()
    };
    for (pos, want) in [(2000, Some(40)), (4000, Some(1000)), (8000, None)] {
        let content = desktop_lyric_at(std::slice::from_ref(&line), true, pos, false);
        assert_eq!(desktop_lyric_wake_ms(&content, pos), want, "pos={pos}");
    }
    line.timed = false;
    let lrc_content = desktop_lyric_at(&[line], true, 2000, false);
    assert_eq!(desktop_lyric_wake_ms(&lrc_content, 2000), None);
}

#[test]
fn test_desktop_lyric_interlude_and_translation_policy() {
    let lines = build_lyrics(
        "",
        "[00:01]留在我身边\n[00:10]下一句译文",
        "[1000,2000]Stay with me(1000,2000)\n[10000,2000]Next line(10000,2000)",
    );
    let content = desktop_lyric_at(&lines, true, 9000, false);
    assert_eq!(content.index, Some(0));
    assert_eq!(content.text, "Stay with me");
    assert_eq!(content.translation, "留在我身边");
    assert_eq!(
        word_progress(&content.line.as_ref().unwrap().words[0], 9000),
        1.0
    );
    assert_eq!(desktop_lyric_wake_ms(&content, 9000), Some(1000));

    let next = desktop_lyric_at(&lines, true, 10_000, false);
    assert_eq!(next.index, Some(1));
    assert_eq!(next.translation, "下一句译文");

    // Policy checks
    assert!(!desktop_lyrics_translation(&[LyricLine {
        text: "我们一起 say goodbye".into(),
        ..Default::default()
    }]));
    assert!(desktop_lyrics_translation(&[
        LyricLine {
            text: "愛".into(),
            ..Default::default()
        },
        LyricLine {
            text: "君をのせて".into(),
            ..Default::default()
        },
    ]));
    assert!(desktop_lyrics_translation(&[LyricLine {
        text: "学校 国体 来世 会場 没頭".into(),
        ..Default::default()
    }]));
    assert!(desktop_lyrics_translation(&[LyricLine {
        text: "山河歲月".into(),
        ..Default::default()
    }]));
    assert!(desktop_lyrics_translation(&[LyricLine {
        text: "사랑해".into(),
        ..Default::default()
    }]));
    assert!(desktop_lyrics_translation(&[LyricLine {
        text: "Let it be".into(),
        ..Default::default()
    }]));

    let dup = LyricLine {
        at_ms: 1000,
        end_ms: 3000,
        text: "山河岁月".into(),
        translation: "山河，岁月。".into(),
        ..Default::default()
    };
    assert_eq!(desktop_lyric_at(&[dup], true, 2000, false).translation, "");
}

#[test]
fn test_desktop_lyric_transitions_and_double_line_modes() {
    let lines = build_lyrics(
        "",
        "",
        "[0000,500]作曲：测试(0,500)\n[1000,2000]我(1000,1000)们(2000,1000)\n[4000,2000]这(4000,1000)里(5000,1000)\n[7000,2000]他(7000,1000)们(8000,1000)",
    );
    assert!(is_credit(&lines[0].text));
    let row1 = desktop_lyric_at(&lines, true, 1500, true);
    assert_eq!(row1.text, "我们");
    assert_eq!(row1.preview, "这里");
    assert_eq!(row1.active_row, 0);
    assert_eq!(desktop_lyric_wake_ms(&row1, 1500), Some(40));

    let row2 = desktop_lyric_at(&lines, true, 4500, true);
    assert_eq!(row2.text, "我们");
    assert_eq!(row2.preview, "这里");
    assert_eq!(row2.active_row, 1);
    assert_eq!(desktop_lyric_wake_ms(&row2, 4500), Some(40));

    let mut state = LyricTransitionState::default();
    state.step(1, "", 0, row1.clone(), 1500, 0, true, false);
    state.step(1, "", 0, row2.clone(), 4500, 3000, true, false);
    assert!(state.changed_ms.is_none());
    assert!(state.row_changed_ms.is_some());

    // Seek backwards cancels transition
    state.step(1, "", 0, row1.clone(), 1500, 3100, true, false);
    assert!(state.previous.text.is_empty());
    assert!(state.changed_ms.is_none());

    // Small forward seek (revision bump or clock drift) cancels transition
    state.step(1, "", 0, row1, 1900, 4000, true, false);
    state.step(1, "", 1, row2.clone(), 2100, 4020, true, false);
    assert!(state.previous.text.is_empty());
    assert!(state.changed_ms.is_none());

    // Reduced motion cancels transition
    let pair2 = desktop_lyric_at(&lines, true, 7500, true);
    state.step(1, "", 1, row2, 4500, 5000, true, false);
    state.step(1, "", 1, pair2.clone(), 7500, 8000, true, false);
    assert!(state.changed_ms.is_some());
    state.step(1, "", 1, pair2, 7550, 8050, true, true);
    assert!(state.previous.text.is_empty());
    assert!(state.changed_ms.is_none());

    // Untimed LRC row 2 reveal curve
    let lrc = build_lyrics("[00:01]我们一起听音乐\n[00:05]让声音陪伴远方", "", "");
    let lrc_row1 = desktop_lyric_at(&lrc, true, 2000, true);
    let lrc_row2 = desktop_lyric_at(&lrc, true, 6000, true);
    let mut lrc_state = LyricTransitionState::default();
    lrc_state.step(1, "", 0, lrc_row1, 2000, 0, true, false);
    lrc_state.step(1, "", 0, lrc_row2.clone(), 6000, 4000, true, false);
    assert_eq!(lrc_state.row_reveal(4000, 1, false), 0.0);
    let mid = lrc_state.row_reveal(4000 + DESKTOP_LYRICS_ROW_FADE_MS / 2, 1, false);
    assert!(mid > 0.0 && mid < 1.0);
    assert_eq!(
        lrc_state.row_reveal(4000 + DESKTOP_LYRICS_ROW_FADE_MS, 1, false),
        1.0
    );
    assert_eq!(
        lrc_state.row_reveal(4000 + DESKTOP_LYRICS_FADE_MS, 1, false),
        1.0
    );
    let _ = DESKTOP_LYRICS_FADE_MS;
}

#[test]
fn test_taskbar_lyrics_two_line_content_and_instrumental() {
    let cases = [
        (
            "Chinese preview",
            "[00:01]我们一起听音乐\n[00:10]让歌声陪伴远方",
            "",
            "让歌声陪伴远方",
            "",
        ),
        (
            "Chinese without whitelist",
            "[00:44.16]那个样子\n[00:48.39]友情 在积蓄",
            "",
            "友情 在积蓄",
            "",
        ),
        (
            "Traditional Chinese",
            "[00:01]山河歲月\n[00:10]風雨同行",
            "",
            "風雨同行",
            "",
        ),
        (
            "Han with duplicate translation",
            "[00:01]那个样子\n[00:10]友情 在积蓄",
            "[00:01]那个，样子。",
            "友情 在积蓄",
            "",
        ),
        (
            "Han with distinct translation",
            "[00:01]学校 国体\n[00:10]Next line",
            "[00:01]学校与国体",
            "",
            "学校与国体",
        ),
        (
            "Chinese with Japanese credit",
            "[00:00]作曲：たなか\n[00:01]那个样子\n[00:10]友情 在积蓄",
            "",
            "友情 在积蓄",
            "",
        ),
        (
            "Japanese without translation",
            "[00:01]愛\n[00:10]君をのせて",
            "",
            "",
            "",
        ),
        (
            "Korean without translation",
            "[00:01]사랑해\n[00:10]다시",
            "",
            "",
            "",
        ),
        (
            "Foreign translation",
            "[00:01]Stay with me\n[00:10]Through the night",
            "[00:01]留在我身边\n[00:10]陪伴漫漫长夜",
            "",
            "留在我身边",
        ),
        (
            "Foreign without translation",
            "[00:01]Stay with me\n[00:10]Through the night",
            "",
            "",
            "",
        ),
    ];

    for (name, lrc, translation, want_preview, want_trans) in cases {
        let lines = build_lyrics(lrc, translation, "");
        let first_sung = lines.iter().find(|l| !is_credit(&l.text)).unwrap();
        let content = taskbar_lyric_at(&lines, true, false, first_sung.at_ms + 1000);
        assert_eq!(content.preview, want_preview, "{name} preview");
        assert_eq!(content.translation, want_trans, "{name} translation");
    }

    let inst = taskbar_lyric_at(&[], true, true, 0);
    assert_eq!(inst.text, "纯音乐，请欣赏");
    assert!(inst.index.is_none());
    assert_eq!(desktop_lyric_wake_ms(&inst, 0), None);
}

#[test]
fn test_taskbar_lyrics_free_space_and_placement_space() {
    let free_cases = [
        (
            "centered buttons",
            vec![
                TaskbarInterval {
                    start: 400,
                    end: 600,
                },
                TaskbarInterval {
                    start: 900,
                    end: 1000,
                },
            ],
            8,
            280,
        ),
        (
            "left before wider right gap",
            vec![TaskbarInterval {
                start: 180,
                end: 500,
            }],
            8,
            164,
        ),
        (
            "left widgets",
            vec![
                TaskbarInterval { start: 0, end: 150 },
                TaskbarInterval {
                    start: 500,
                    end: 800,
                },
            ],
            158,
            280,
        ),
        (
            "overlapping intervals",
            vec![
                TaskbarInterval {
                    start: 400,
                    end: 800,
                },
                TaskbarInterval { start: 0, end: 450 },
                TaskbarInterval {
                    start: 900,
                    end: 1000,
                },
            ],
            0,
            0,
        ),
        (
            "narrow but usable",
            vec![
                TaskbarInterval { start: 0, end: 600 },
                TaskbarInterval {
                    start: 800,
                    end: 1000,
                },
            ],
            608,
            184,
        ),
        (
            "full",
            vec![TaskbarInterval {
                start: 0,
                end: 1000,
            }],
            0,
            0,
        ),
        ("unknown", vec![], 0, 0),
        (
            "invalid",
            vec![TaskbarInterval { start: 20, end: 10 }],
            0,
            0,
        ),
    ];
    for (name, occ, want_x, want_w) in free_cases {
        let (x, w) = taskbar_lyrics_free_space(1000, 280, 100, 8, &occ);
        assert_eq!((x, w), (want_x, want_w), "{name}");
    }

    let place_cases = [
        (
            "centered left gap",
            false,
            vec![
                TaskbarInterval {
                    start: 400,
                    end: 600,
                },
                TaskbarInterval {
                    start: 900,
                    end: 1000,
                },
            ],
            8,
            280,
        ),
        (
            "centered left widgets",
            false,
            vec![
                TaskbarInterval { start: 0, end: 150 },
                TaskbarInterval {
                    start: 460,
                    end: 600,
                },
                TaskbarInterval {
                    start: 900,
                    end: 1000,
                },
            ],
            158,
            280,
        ),
        (
            "centered left full hides",
            false,
            vec![
                TaskbarInterval { start: 0, end: 150 },
                TaskbarInterval {
                    start: 220,
                    end: 620,
                },
                TaskbarInterval {
                    start: 900,
                    end: 1000,
                },
            ],
            0,
            0,
        ),
        (
            "centered pushed to left hides",
            false,
            vec![
                TaskbarInterval { start: 0, end: 600 },
                TaskbarInterval {
                    start: 880,
                    end: 1000,
                },
            ],
            0,
            0,
        ),
        (
            "left taskbar anchors beside tray",
            true,
            vec![
                TaskbarInterval { start: 0, end: 300 },
                TaskbarInterval {
                    start: 880,
                    end: 1000,
                },
            ],
            592,
            280,
        ),
        (
            "left taskbar stays fixed",
            true,
            vec![
                TaskbarInterval { start: 0, end: 500 },
                TaskbarInterval {
                    start: 880,
                    end: 1000,
                },
            ],
            592,
            280,
        ),
        (
            "left taskbar shrinks from left",
            true,
            vec![
                TaskbarInterval { start: 0, end: 700 },
                TaskbarInterval {
                    start: 880,
                    end: 1000,
                },
            ],
            708,
            164,
        ),
        (
            "classic Win10 ReBar",
            true,
            vec![TaskbarInterval { start: 0, end: 400 }],
            712,
            280,
        ),
        (
            "left taskbar full hides",
            true,
            vec![
                TaskbarInterval { start: 0, end: 800 },
                TaskbarInterval {
                    start: 880,
                    end: 1000,
                },
            ],
            0,
            0,
        ),
        (
            "left taskbar right side full",
            true,
            vec![
                TaskbarInterval { start: 0, end: 120 },
                TaskbarInterval {
                    start: 480,
                    end: 1000,
                },
            ],
            0,
            0,
        ),
        ("left taskbar unknown hides", true, vec![], 0, 0),
    ];
    for (name, left_taskbar, occ, want_x, want_w) in place_cases {
        let (x, w) = taskbar_lyrics_placement_space(1000, 280, 100, 8, &occ, left_taskbar);
        assert_eq!((x, w), (want_x, want_w), "{name}");
    }
}

#[test]
fn test_taskbar_draw_x_scroll_and_cover_placement() {
    for (x, avail, width, progress, right, want) in [
        (10.0f32, 100.0, 80.0, 0.0, false, 10.0),
        (10.0, 100.0, 80.0, 0.0, true, 30.0),
        (10.0, 100.0, 300.0, 0.0, false, 10.0),
        (10.0, 100.0, 300.0, 0.0, true, 10.0),
        (10.0, 100.0, 300.0, 100.0, false, -35.0),
        (10.0, 100.0, 300.0, 100.0, true, -35.0),
        (10.0, 100.0, 300.0, 500.0, false, -190.0),
        (10.0, 100.0, 300.0, 500.0, true, -190.0),
    ] {
        assert_eq!(taskbar_lyric_draw_x(x, avail, width, progress, right), want);
    }

    for (w, avail, prog, want) in [
        (80.0, 100.0, 0.0, 0.0),
        (80.0, 100.0, 80.0, 0.0),
        (300.0, 100.0, 0.0, 0.0),
        (300.0, 100.0, 100.0, -45.0),
        (300.0, 100.0, 300.0, -200.0),
        (300.0, 100.0, 500.0, -200.0),
    ] {
        assert_eq!(taskbar_lyric_offset(w, avail, prog), want);
    }

    for (dpi, height, x, y, size, right_x) in [
        (96u32, 42i32, 106i32, 24i32, 34i32, 660i32),
        (144, 63, 109, 26, 51, 640),
        (192, 84, 112, 28, 68, 620),
        (96, 28, 106, 22, 24, 670),
        (120, 53, 108, 25, 43, 649),
    ] {
        let mut base = TaskbarLyricsPlacement {
            parent: 1,
            taskbar: 2,
            x: 100,
            y: 20,
            width: 600,
            height,
            dpi,
            dark: true,
            right_aligned: false,
        };
        let p = taskbar_lyrics_cover_placement(base);
        assert_eq!((p.x, p.y, p.width, p.height), (x, y, size, size));
        base.right_aligned = true;
        let rp = taskbar_lyrics_cover_placement(base);
        assert_eq!((rp.x, rp.y, rp.width, rp.height), (right_x, y, size, size));
    }

    for bad in [
        TaskbarLyricsPlacement::default(),
        TaskbarLyricsPlacement {
            parent: 1,
            width: 600,
            height: 4,
            dpi: 96,
            ..Default::default()
        },
        TaskbarLyricsPlacement {
            parent: 1,
            width: 10,
            height: 42,
            dpi: 96,
            ..Default::default()
        },
    ] {
        assert_eq!(
            taskbar_lyrics_cover_placement(bad),
            TaskbarLyricsPlacement::default()
        );
    }
}

#[test]
fn test_frame_snapshot_and_single_line_normalization() {
    assert_eq!(
        taskbar_single_line("风😀\r\ne\u{0301}\t終"),
        "风😀 e\u{0301} 終"
    );
    let lines = build_lyrics(
        "",
        "",
        "[1000,2000]我(1000,1000)们(2000,1000)\n[4000,2000]这(4000,1000)里(5000,1000)",
    );
    let snap = build_frame_snapshot(
        &lines,
        &SnapshotConfig {
            track_id: 7,
            track_title: "Test",
            artist_names: "Artist",
            playing: true,
            position_ms: 4500,
            duration_ms: 10_000,
            double_line: true,
            desktop_color_hex: "#b1f1cb",
            dpi: 144,
            taskbar_height_px: 63,
            revision: 3,
            ..Default::default()
        },
    );
    assert_eq!(snap.active_line_index, Some(1));
    assert_eq!(snap.primary_text, "我们");
    assert_eq!(snap.secondary_text, "这里");
    assert_eq!(snap.primary_progress, 1.0);
    assert_eq!(snap.current_word_progress.len(), 2);
    assert!((snap.current_word_progress[0] - 0.5).abs() < 1e-6);
    assert_eq!(snap.current_word_progress[1], 0.0);
    assert_eq!(snap.taskbar_cover, taskbar_cover_geometry(144, 63));
    assert_eq!(snap.revision, 3);
}
