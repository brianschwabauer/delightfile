//! The desktop's font and its reduced-motion setting, on Linux
//! ([`crate::style`]).
//!
//! Both come from the settings portal the light and dark side does
//! ([`super::appearance`]), which passes on the GNOME settings every GTK
//! desktop keeps and, on Plasma, KDE's. The font's name is then
//! fontconfig's to turn into a file: `fc-match` answers with the file and the
//! face in it, substitutions and all, which is the same answer every other
//! program on the desktop drew its text from.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use super::appearance::{start_portal, NAMESPACE, PORTAL, PORTAL_PATH, SETTINGS};
use super::dbus::{marshal_body, Bus, Reader, Value};
use crate::style::{Face, Style};

pub fn read() -> Style {
    let mut bus = Bus::session()
        .and_then(|mut bus| start_portal(&mut bus).map(|()| bus))
        .map_err(|e| log::debug!("no portal to ask for the font: {e}"))
        .ok();
    let mut setting = |namespace: &str, key: &str| {
        let bus = bus.as_mut()?;
        read_setting(bus, namespace, key)
            .map_err(|e| log::debug!("{namespace} {key}: {e}"))
            .ok()
    };
    let reduced_motion = setting(NAMESPACE, "reduced-motion").and_then(|v| v.as_u64()) == Some(1)
        || setting("org.gnome.desktop.interface", "enable-animations").and_then(|v| truth(&v))
            == Some(false)
        || setting("org.kde.kdeglobals.KDE", "AnimationDurationFactor")
            .and_then(|v| text(&v)?.trim().parse::<f32>().ok())
            == Some(0.0);
    let name = setting("org.gnome.desktop.interface", "font-name")
        .and_then(|v| Some(pango_family(&text(&v)?)))
        .or_else(|| {
            setting("org.kde.kdeglobals.General", "font").and_then(|v| Some(qt_family(&text(&v)?)))
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "sans-serif".to_string());
    Style {
        face: matched(&name),
        reduced_motion,
    }
}

/// One setting. `Read`, which every version of the portal has, and whose extra
/// variant [`innermost`] looks through.
fn read_setting(bus: &mut Bus, namespace: &str, key: &str) -> Result<Value, String> {
    let body = marshal_body(
        "ss",
        &[
            Value::Str(namespace.to_string()),
            Value::Str(key.to_string()),
        ],
    )?;
    let reply = bus.call(PORTAL, PORTAL_PATH, SETTINGS, "Read", Some("ss"), &body)?;
    Reader::new(&reply).value("v")
}

fn innermost(value: &Value) -> &Value {
    match value {
        Value::Variant(_, inside) => innermost(inside),
        plain => plain,
    }
}

fn text(value: &Value) -> Option<String> {
    innermost(value).as_str().map(str::to_string)
}

fn truth(value: &Value) -> Option<bool> {
    match innermost(value) {
        Value::Bool(yes) => Some(*yes),
        _ => None,
    }
}

/// The family in a Pango description, `Adwaita Sans 11` or `Cantarell Bold
/// 11`: without the size, and without the style, since body text wants the
/// regular one whatever the desktop's titles are set in.
fn pango_family(name: &str) -> String {
    const STYLES: &[&str] = &[
        "thin",
        "light",
        "regular",
        "book",
        "medium",
        "semi-bold",
        "semibold",
        "bold",
        "heavy",
        "black",
        "italic",
        "oblique",
        "roman",
        "condensed",
    ];
    let mut words: Vec<&str> = name.split_whitespace().collect();
    if words.last().is_some_and(|size| size.parse::<f32>().is_ok()) {
        words.pop();
    }
    while words.len() > 1
        && words
            .last()
            .is_some_and(|word| STYLES.contains(&word.to_ascii_lowercase().as_str()))
    {
        words.pop();
    }
    words.join(" ").trim_end_matches(',').to_string()
}

/// The family in a Qt font string: `Noto Sans,10,-1,5,50,0,0,0,0,0`.
fn qt_family(font: &str) -> String {
    font.split(',')
        .next()
        .unwrap_or_default()
        .trim()
        .to_string()
}

/// The regular face fontconfig gives for a family.
fn matched(family: &str) -> Option<Face> {
    // `-`, `:`, `,` and `\` mean something in a fontconfig pattern.
    let mut pattern = String::new();
    for c in family.chars() {
        if matches!(c, '-' | ':' | ',' | '\\') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push_str(":weight=80:slant=0");
    let output = Command::new("fc-match")
        .args(["-f", "%{index}\n%{file}", "--"])
        .arg(&pattern)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    parse_match(&String::from_utf8(output.stdout).ok()?)
}

/// `fc-match`'s two lines. The index's low half is the face in a collection;
/// its high half names an instance of a variable font, which egui cannot be
/// asked for and whose default is the regular one.
fn parse_match(answer: &str) -> Option<Face> {
    let (index, path) = answer.split_once('\n')?;
    let index: u32 = index.trim().parse().ok()?;
    let path = PathBuf::from(path.trim_end_matches('\n'));
    path.is_absolute().then_some(Face {
        path,
        index: index & 0xffff,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names desktops write, and the family asked for each.
    #[test]
    fn a_desktops_font_name_gives_its_family() {
        for (written, family) in [
            ("Adwaita Sans 11", "Adwaita Sans"),
            ("Cantarell 11", "Cantarell"),
            ("Cantarell Bold Italic 10.5", "Cantarell"),
            ("Noto Sans, 10", "Noto Sans"),
            ("Inter", "Inter"),
            ("Roman 12", "Roman"),
        ] {
            assert_eq!(pango_family(written), family, "{written}");
        }
        assert_eq!(qt_family("Noto Sans,10,-1,5,50,0,0,0,0,0"), "Noto Sans");
    }

    #[test]
    fn fontconfigs_answer_is_a_file_and_a_face_in_it() {
        assert_eq!(
            parse_match("2\n/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
            Some(Face {
                path: "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc".into(),
                index: 2,
            })
        );
        // A variable font's named instance: the face, not the instance.
        assert_eq!(
            parse_match("262144\n/f/A.ttf").map(|face| face.index),
            Some(0)
        );
        assert_eq!(parse_match(""), None);
        assert_eq!(parse_match("0\n"), None);
    }
}
