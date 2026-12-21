//! Unit tests for theme_core (tokens, theme JSON, contrast).

use super::*;

/// Tests do not depend on implementation helpers; they build expected values via gpui's conversion path.
fn h(value: u32) -> Hsla {
    rgb(value).into()
}

#[test]
fn dark_tokens_match_spec() {
    let theme = Theme::dark();
    assert_eq!(theme.appearance, Appearance::Dark);
    assert_eq!(theme.bg0, h(0x16181e));
    assert_eq!(theme.bg1, h(0x1b1e25));
    assert_eq!(theme.bg2, h(0x232733));
    assert_eq!(theme.bg3, h(0x2b3040));
    assert_eq!(theme.fg0, h(0xd7dae3));
    assert_eq!(theme.fg2, h(0x9197a9));
    assert_eq!(theme.border, h(0x262b36));
    assert_eq!(theme.err, h(0xe06c75));
    assert_eq!(theme.syntax.keyword, h(0xc678dd));
    assert_eq!(theme.syntax.macro_, h(0x56b6c2));
    assert_eq!(theme.syntax.punctuation, h(0xabb2bf));
}

#[test]
fn light_tokens_match_spec() {
    let theme = Theme::light();
    assert_eq!(theme.appearance, Appearance::Light);
    assert_eq!(theme.bg0, h(0xf0f1f4));
    assert_eq!(theme.bg1, h(0xffffff));
    assert_eq!(theme.fg0, h(0x333845));
    assert_eq!(theme.syntax.keyword, h(0xa626a4));
    assert_eq!(theme.syntax.punctuation, h(0x383a42));
}

#[test]
fn dark_and_light_surfaces_differ() {
    assert_ne!(Theme::dark().bg0, Theme::light().bg0);
    assert_ne!(Theme::dark().fg0, Theme::light().fg0);
}

#[test]
fn project_palette_cycles() {
    assert_eq!(project_color(0), h(0xef4444));
    assert_eq!(project_color(4), h(0xa855f7));
    // one full cycle in 5 steps
    assert_eq!(project_color(5), project_color(0));
    assert_eq!(project_color(11), project_color(1));
}

#[test]
fn hex_round_trips_through_hsla() {
    // Every palette color plus black/white/gray survives u32 → Hsla → u32 unchanged (the bake-to-DB-and-back path).
    for value in IDENTITY_PALETTE_HEXES
        .iter()
        .copied()
        .chain([0x000000, 0xffffff, 0x808080, 0xd97757])
    {
        assert_eq!(hex_from_color(color_from_hex(value)), value, "{value:06x}");
    }
}

#[test]
fn thread_palette_cycles() {
    assert_eq!(thread_color(0), h(0x61afef));
    assert_eq!(thread_color(2), h(0xc678dd));
    // one full cycle in 3 steps
    assert_eq!(thread_color(3), thread_color(0));
}

#[test]
fn accent_dim_only_lowers_alpha() {
    let base = h(0x7c8cf8);
    let dim = accent_dim(base);
    assert!((dim.a - 0.16).abs() < 1e-6);
    // Hue, saturation, and lightness are unchanged (only the surface is made fainter)
    assert_eq!((dim.h, dim.s, dim.l), (base.h, base.s, base.l));
}

#[test]
fn editor_selection_is_28_percent() {
    assert!((editor_selection().a - 0.28).abs() < 1e-6);
}

#[test]
fn folder_icon_mixes_between_base_and_bg3() {
    let dark = Theme::dark();
    let icon = dark.folder_icon().to_rgb();
    let base = rgb(FOLDER_ICON_BASE);
    let bg3 = dark.bg3.to_rgb();
    assert!((icon.a - 1.0).abs() < 1e-6);
    // Each channel lies between the base and bg3 (55% / 45% blend)
    for (mixed, from, to) in [
        (icon.r, base.r, bg3.r),
        (icon.g, base.g, bg3.g),
        (icon.b, base.b, bg3.b),
    ] {
        let low = from.min(to);
        let high = from.max(to);
        assert!(mixed >= low - 1e-6 && mixed <= high + 1e-6);
    }
}

/// Every bundled theme parses, can be looked up by either id or display name, and has the declared appearance.
/// This test catches JSON breakage (typos, missing keys, unknown keys) in every build artifact.
#[test]
fn embedded_themes_parse() {
    assert_eq!(embedded_themes().len(), EMBEDDED_THEME_JSONS.len());
    for (id, theme) in embedded_themes() {
        // The same theme is found by id or by the JSON's name (either may be written in settings.json).
        assert_eq!(
            Theme::builtin(id).as_ref(),
            Some(theme),
            "cannot look up by id: {id}"
        );
        assert_eq!(
            Theme::builtin(theme.name.as_ref()).as_ref(),
            Some(theme),
            "cannot look up by display name: {id}"
        );
        // `resolve` (startup resolution) goes through the same path.
        assert_eq!(&resolve(id, None), theme);
    }
    assert_eq!(
        Theme::builtin("solarized-light").map(|theme| theme.appearance),
        Some(Appearance::Light)
    );
    assert_eq!(
        Theme::builtin("Gruvbox Dark").map(|theme| theme.appearance),
        Some(Appearance::Dark)
    );
    // Bundled themes specify every token; the name check ensures no dark/light base values show through:
    // A display name overridden by JSON proves the JSON was read.
    for (_, theme) in embedded_themes() {
        assert_ne!(theme.name.as_ref(), DARK_THEME_NAME);
        assert_ne!(theme.name.as_ref(), LIGHT_THEME_NAME);
    }
}

#[test]
fn load_resolves_builtins_and_reports_errors() {
    assert_eq!(Theme::builtin(DARK_THEME_NAME), Some(Theme::dark()));
    assert_eq!(Theme::builtin(LIGHT_THEME_NAME), Some(Theme::light()));
    assert_eq!(Theme::builtin("nope"), None);

    assert!(Theme::load(&ThemeSource::BuiltIn(DARK_THEME_NAME)).is_ok());
    assert!(Theme::load(&ThemeSource::BuiltIn("nope")).is_err());
    // A nonexistent user theme JSON is a load error
    assert!(Theme::load(&ThemeSource::User(PathBuf::from("/x/theme.json"))).is_err());
}

#[test]
fn user_theme_overrides_base() {
    let dir = std::env::temp_dir().join(format!("mycoder_theme_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("midnight.json");
    // Override only some tokens on a light base. `syntax.keyword` uses #rrggbbaa (with alpha).
    std::fs::write(
        &path,
        r##"{ "name": "Midnight", "appearance": "light", "bg0": "#000000",
             "chat_step_bg": "#112233",
             "syntax": { "keyword": "#ff0088ff" } }"##,
    )
    .unwrap();

    let theme = Theme::load(&ThemeSource::User(path.clone())).expect("can load");
    assert_eq!(theme.name.as_ref(), "Midnight");
    assert_eq!(theme.appearance, Appearance::Light); // base = light
    assert_eq!(theme.bg0, h(0x000000)); // overridden
    assert_eq!(theme.bg1, Theme::light().bg1); // unspecified → base
    assert_eq!(theme.syntax.keyword, h(0xff0088)); // alpha=ff → opaque
    assert_eq!(theme.syntax.string, Theme::light().syntax.string); // unspecified → base
    assert_eq!(theme.chat_step_bg, Some(h(0x112233))); // specified → paint with that color
    assert_eq!(theme.chat_agent_bg, None); // unspecified → not painted
    assert_eq!(Theme::dark().chat_step_bg, None); // built-in does not paint = the old appearance

    // The list has 2 built-ins + 5 bundled + 1 user theme (the user theme last).
    let list = available_themes(Some(&dir));
    assert_eq!(list.len(), 2 + EMBEDDED_THEME_JSONS.len() + 1);
    assert_eq!(list[0].1, ThemeSource::BuiltIn(DARK_THEME_NAME));
    assert!(matches!(list.last().unwrap().1, ThemeSource::User(_)));
    // `resolve` finds a user theme by matching its name.
    assert_eq!(resolve("Midnight", Some(&dir)).bg0, h(0x000000));
    assert_eq!(
        resolve("mycoder-light", Some(&dir)).appearance,
        Appearance::Light
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn token_keys_round_trip_and_are_unique() {
    let mut keys = std::collections::HashSet::new();
    for token in ThemeToken::ALL {
        assert_eq!(ThemeToken::from_key(token.key()), Some(token));
        assert!(keys.insert(token.key()), "duplicate key: {}", token.key());
    }
    assert_eq!(ThemeToken::from_key("nope"), None);
}

#[test]
fn overrides_replace_only_listed_tokens() {
    let mut theme = Theme::dark();
    apply_overrides(
        &mut theme,
        [
            ("bg1", "#101010"),
            ("syntax.keyword", "#ff0000"),
            ("chat_user_bg", "#00ff00"),
            ("unknown", "#123456"), // skip unknown keys
            ("fg0", "not-a-color"), // skip unreadable colors
        ],
    );
    assert_eq!(theme.bg1, h(0x101010));
    assert_eq!(theme.syntax.keyword, h(0xff0000));
    assert_eq!(theme.chat_user_bg, Some(h(0x00ff00)));
    assert_eq!(theme.fg0, Theme::dark().fg0);
    assert_eq!(theme.bg2, Theme::dark().bg2);
}

#[test]
fn chat_tokens_fall_back_to_the_surface_they_replace() {
    let theme = Theme::dark();
    assert_eq!(ThemeToken::ChatStepBg.effective(&theme), theme.bg1);
    assert_eq!(ThemeToken::ChatAgentBg.effective(&theme), theme.bg1);
    assert_eq!(ThemeToken::ChatUserBg.effective(&theme), theme.bg2);
    assert_eq!(hex_string(h(0x1b1e25)), "#1b1e25");
    assert_eq!(hex_string(h(0x1b1e25).alpha(0.5)), "#1b1e2580");
    assert_eq!(
        parse_hex("#1b1e2580").map(hex_string).as_deref(),
        Some("#1b1e2580")
    );
}

#[test]
fn every_color_field_has_a_token() {
    // If you add a color field to Theme, the destructuring below fails to compile — add it to ThemeToken too.
    let mut theme = Theme::dark();
    let mut assigned = std::collections::BTreeSet::new();
    for (index, token) in ThemeToken::ALL.into_iter().enumerate() {
        let color = (index as u32 + 1) * 0x0a0b0c;
        token.set(&mut theme, h(color));
        assigned.insert(color);
    }
    let Theme {
        name: _,
        appearance: _,
        bg0,
        bg1,
        bg2,
        bg3,
        fg0,
        fg1,
        fg2,
        border,
        ok,
        warn,
        err,
        chat_step_bg,
        chat_agent_bg,
        chat_user_bg,
        syntax:
            SyntaxColors {
                keyword,
                function,
                type_,
                string,
                number,
                comment,
                macro_,
                punctuation,
            },
    } = theme;
    let optional = [chat_step_bg, chat_agent_bg, chat_user_bg];
    assert!(
        optional.iter().all(Option::is_some),
        "chat tokens switch to being painted too"
    );
    let fields: std::collections::BTreeSet<u32> = [
        bg0,
        bg1,
        bg2,
        bg3,
        fg0,
        fg1,
        fg2,
        border,
        ok,
        warn,
        err,
        keyword,
        function,
        type_,
        string,
        number,
        comment,
        macro_,
        punctuation,
    ]
    .into_iter()
    .chain(optional.into_iter().flatten())
    .map(hex_from_color)
    .collect();
    assert_eq!(
        fields, assigned,
        "every color field can be changed from ThemeToken"
    );
}

#[test]
fn restore_copies_one_token_including_unpainted_chat_tokens() {
    let base = Theme::dark();
    let mut theme = Theme::dark();
    ThemeToken::Bg1.set(&mut theme, h(0x101010));
    ThemeToken::ChatStepBg.set(&mut theme, h(0x202020));
    ThemeToken::ChatStepBg.restore(&base, &mut theme);
    assert_eq!(theme.chat_step_bg, None, "restored to not painted");
    // The color shown after restoring is the overridden bg1 (the chat surface).
    assert_eq!(ThemeToken::ChatStepBg.effective(&theme), h(0x101010));
    ThemeToken::Bg1.restore(&base, &mut theme);
    assert_eq!(theme.bg1, base.bg1);
}

/// Re-reading a saved JSON restores the same name, appearance, and colors (unpainted chat surfaces stay unpainted).
#[test]
fn saved_theme_reads_back_as_the_same_theme() {
    let dir = std::env::temp_dir().join(format!("mycoder_save_theme_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut theme = Theme::light();
    theme.name = "My theme #1".into();
    ThemeToken::Bg1.set(&mut theme, h(0x101418));
    ThemeToken::SyntaxKeyword.set(&mut theme, h(0xff0088).alpha(0.5));
    ThemeToken::ChatStepBg.set(&mut theme, h(0x0f1a24));

    let path = save_new_user_theme(&dir, &theme).expect("can save");
    assert_eq!(path, dir.join("My theme #1.json"));
    let loaded = Theme::load(&ThemeSource::User(path)).expect("can reload");
    assert_eq!(loaded.name, theme.name);
    assert_eq!(loaded.appearance, Appearance::Light);
    for token in ThemeToken::ALL {
        assert_eq!(
            hex_string(token.effective(&loaded)),
            hex_string(token.effective(&theme)),
            "{token:?}"
        );
    }
    assert_eq!(
        loaded.chat_agent_bg, None,
        "unpainted surfaces stay unpainted"
    );
    assert!(loaded.chat_step_bg.is_some());

    // If a file with the same name exists, add a number (do not overwrite the previous file).
    let second = save_new_user_theme(&dir, &theme).expect("can save");
    assert_eq!(second, dir.join("My theme #1-2.json"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn theme_names_cannot_reuse_existing_names_or_file_names() {
    let dir = std::env::temp_dir().join(format!("mycoder_theme_names_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("can create");
    std::fs::write(dir.join("midnight-file.json"), r#"{ "name": "Midnight" }"#).expect("can write");
    for taken in [
        "mycoder Dark",
        "mycoder-dark",
        "solarized dark",
        "Solarized-Light",
        " Midnight ",
        "MIDNIGHT-FILE",
    ] {
        assert!(theme_name_taken(taken, Some(&dir)), "{taken}");
    }
    assert!(!theme_name_taken("Midnight 2", Some(&dir)));
    assert!(!theme_name_taken("My theme", None));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn theme_file_names_are_safe_on_every_os() {
    assert_eq!(theme_file_stem("My Theme"), "My Theme");
    assert_eq!(theme_file_stem("a/b:c*d?"), "a-b-c-d-");
    assert_eq!(theme_file_stem("  ..  "), "theme");
    assert_eq!(theme_file_stem("con"), "con-theme");
    assert_eq!(theme_file_stem("Night sea"), "Night sea");
}

/// WCAG 2 relative luminance of an sRGB color (0 = black, 1 = white).
fn relative_luminance(color: Hsla) -> f32 {
    let rgba = color.to_rgb();
    let channel = |value: f32| {
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgba.r) + 0.7152 * channel(rgba.g) + 0.0722 * channel(rgba.b)
}

/// WCAG contrast ratio between two colors (1 = identical, 21 = black on white).
fn contrast_ratio(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (relative_luminance(a), relative_luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Text tokens must stay readable: WCAG AA (4.5:1) for normal text on every surface they are
/// drawn on (fg2 is muted, but muted is a hierarchy, not an excuse for unreadable).
/// Measured ratios (dark: fg0 12.70/11.94/10.66/9.39, fg1 6.86/6.45/5.76/5.07,
/// fg2 6.09/5.72/5.11/4.50 on bg0/bg1/bg2/bg3; light: fg0 10.37/11.72/11.72/9.72,
/// fg1 5.35/6.05/6.05/5.02, fg2 4.83/5.45/5.45/4.52).
#[test]
fn text_tokens_meet_wcag_aa_on_every_surface() {
    for (label, theme) in [("dark", Theme::dark()), ("light", Theme::light())] {
        let surfaces = [
            ("bg0", theme.bg0),
            ("bg1", theme.bg1),
            ("bg2", theme.bg2),
            ("bg3", theme.bg3),
        ];
        let text = [("fg0", theme.fg0), ("fg1", theme.fg1), ("fg2", theme.fg2)];
        let mut report = String::new();
        for (text_name, color) in text {
            for (surface_name, surface) in surfaces {
                let ratio = contrast_ratio(color, surface);
                report.push_str(&format!(
                    "{label} {text_name}/{surface_name}: {ratio:.2}:1\n"
                ));
                assert!(
                    ratio >= 4.5,
                    "WCAG AA (4.5:1) for normal text is not met:\n{report}"
                );
            }
        }
        // fg2 is the muted level: it must stay quieter than fg1 on every surface.
        for (surface_name, surface) in surfaces {
            assert!(
                contrast_ratio(theme.fg2, surface) < contrast_ratio(theme.fg1, surface),
                "{label} fg2 must stay muted (below fg1) on {surface_name}"
            );
        }
    }
}
