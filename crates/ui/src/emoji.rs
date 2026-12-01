//! Emoji shortcodes in names (O20, A08). Writing `:rocket:` in the name of a Task, thread, or terminal tab
//! turns it into 🚀 (same notation as GitHub / Slack). The table holds only common entries (gitmoji and common ones).
//! Unknown `:word:` codes and time-like strings such as `12:30:45` are left as-is.

/// Shortcode → emoji (sorted by name for binary search).
const SHORTCODES: &[(&str, &str)] = &[
    ("+1", "👍"),
    ("-1", "👎"),
    ("100", "💯"),
    ("adhesive_bandage", "🩹"),
    ("alarm_clock", "⏰"),
    ("alembic", "⚗️"),
    ("ambulance", "🚑"),
    ("arrow_down", "⬇️"),
    ("arrow_up", "⬆️"),
    ("art", "🎨"),
    ("bangbang", "‼️"),
    ("beers", "🍻"),
    ("bell", "🔔"),
    ("bento", "🍱"),
    ("bike", "🚲"),
    ("book", "📖"),
    ("bookmark", "🔖"),
    ("books", "📚"),
    ("boom", "💥"),
    ("brain", "🧠"),
    ("bricks", "🧱"),
    ("bug", "🐛"),
    ("building_construction", "🏗️"),
    ("bulb", "💡"),
    ("busts_in_silhouette", "👥"),
    ("cake", "🍰"),
    ("calendar", "📅"),
    ("camera_flash", "📸"),
    ("card_file_box", "🗃️"),
    ("cat", "🐱"),
    ("chart_with_upwards_trend", "📈"),
    ("children_crossing", "🚸"),
    ("clap", "👏"),
    ("clipboard", "📋"),
    ("cloud", "☁️"),
    ("clown_face", "🤡"),
    ("coffee", "☕"),
    ("coffin", "⚰️"),
    ("computer", "💻"),
    ("construction", "🚧"),
    ("crown", "👑"),
    ("dizzy", "💫"),
    ("dog", "🐶"),
    ("egg", "🥚"),
    ("email", "📧"),
    ("eyes", "👀"),
    ("file_folder", "📁"),
    ("fire", "🔥"),
    ("floppy_disk", "💾"),
    ("gear", "⚙️"),
    ("gem", "💎"),
    ("ghost", "👻"),
    ("gift", "🎁"),
    ("globe_with_meridians", "🌐"),
    ("goal_net", "🥅"),
    ("green_heart", "💚"),
    ("hammer", "🔨"),
    ("heart", "❤️"),
    ("heavy_minus_sign", "➖"),
    ("heavy_plus_sign", "➕"),
    ("hourglass", "⌛"),
    ("inbox_tray", "📥"),
    ("iphone", "📱"),
    ("key", "🔑"),
    ("keyboard", "⌨️"),
    ("label", "🏷️"),
    ("link", "🔗"),
    ("lipstick", "💄"),
    ("lock", "🔒"),
    ("loud_sound", "🔊"),
    ("mag", "🔍"),
    ("mega", "📣"),
    ("memo", "📝"),
    ("microscope", "🔬"),
    ("money_with_wings", "💸"),
    ("monocle_face", "🧐"),
    ("moon", "🌙"),
    ("muscle", "💪"),
    ("mute", "🔇"),
    ("necktie", "👔"),
    ("ok_hand", "👌"),
    ("outbox_tray", "📤"),
    ("package", "📦"),
    ("page_facing_up", "📄"),
    ("paperclip", "📎"),
    ("passport_control", "🛂"),
    ("pencil2", "✏️"),
    ("pizza", "🍕"),
    ("point_right", "👉"),
    ("poop", "💩"),
    ("pray", "🙏"),
    ("pushpin", "📌"),
    ("question", "❓"),
    ("rainbow", "🌈"),
    ("recycle", "♻️"),
    ("rewind", "⏪"),
    ("robot", "🤖"),
    ("rocket", "🚀"),
    ("rotating_light", "🚨"),
    ("safety_vest", "🦺"),
    ("satellite", "📡"),
    ("scissors", "✂️"),
    ("see_no_evil", "🙈"),
    ("seedling", "🌱"),
    ("shield", "🛡️"),
    ("snowflake", "❄️"),
    ("sparkles", "✨"),
    ("speech_balloon", "💬"),
    ("star", "⭐"),
    ("stethoscope", "🩺"),
    ("sunny", "☀️"),
    ("tada", "🎉"),
    ("technologist", "🧑‍💻"),
    ("telescope", "🔭"),
    ("test_tube", "🧪"),
    ("thinking", "🤔"),
    ("thread", "🧵"),
    ("thumbsdown", "👎"),
    ("thumbsup", "👍"),
    ("triangular_flag_on_post", "🚩"),
    ("trophy", "🏆"),
    ("truck", "🚚"),
    ("twisted_rightwards_arrows", "🔀"),
    ("wastebasket", "🗑️"),
    ("wave", "👋"),
    ("wheelchair", "♿"),
    ("white_check_mark", "✅"),
    ("wrench", "🔧"),
    ("x", "❌"),
    ("zap", "⚡"),
];

/// The emoji for `code` (without colons).
pub fn emoji_for(code: &str) -> Option<&'static str> {
    SHORTCODES
        .binary_search_by(|(name, _)| (*name).cmp(code))
        .ok()
        .map(|index| SHORTCODES[index].1)
}

/// `:rocket: to fix` → `🚀 to fix`. Unknown codes and codes containing anything other than lowercase letters / digits / `_` `+` `-` between the colons
/// are left as-is.
pub fn expand_shortcodes(text: &str) -> String {
    if !text.contains(':') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(':') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let code_end = after
            .find(|character: char| {
                !(character.is_ascii_lowercase()
                    || character.is_ascii_digit()
                    || matches!(character, '_' | '+' | '-'))
            })
            .unwrap_or(after.len());
        let closed = after[code_end..].starts_with(':');
        match emoji_for(&after[..code_end]).filter(|_| closed && code_end > 0) {
            Some(emoji) => {
                out.push_str(emoji);
                rest = &after[code_end + 1..];
            }
            None => {
                out.push(':');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_for_lookup() {
        assert!(
            SHORTCODES.windows(2).all(|pair| pair[0].0 < pair[1].0),
            "sorted by name for binary search"
        );
    }

    #[test]
    fn shortcodes_become_emoji_and_the_rest_stays() {
        assert_eq!(expand_shortcodes(":rocket: to fix"), "🚀 to fix");
        assert_eq!(
            expand_shortcodes("fix :bug: and :sparkles:"),
            "fix 🐛 and ✨"
        );
        assert_eq!(expand_shortcodes(":+1: ok"), "👍 ok");
        assert_eq!(
            expand_shortcodes("meet at 12:30:45"),
            "meet at 12:30:45",
            "time"
        );
        assert_eq!(expand_shortcodes(":unknown_code: x"), ":unknown_code: x");
        assert_eq!(expand_shortcodes("a: b :c"), "a: b :c");
        assert_eq!(expand_shortcodes("::rocket::"), ":🚀:");
        assert_eq!(expand_shortcodes("no colons"), "no colons");
    }
}
