//! What to call things: units, desktop entries and processes, in words a person would use.
use bare::{cli::base, prelude::*, rt, sys};

pub fn text(b: &[u8]) -> String { String::from_utf8_lossy(b).into_owned() }
pub fn read(path: &str) -> Option<Vec<u8>> { sys::read_file(path.as_bytes()).ok() }
pub fn home(rest: &str) -> String { format!("{}{rest}", text(rt::getenv(b"HOME").unwrap_or_default())) }

/// The value of a key in an ini file's first section that has it.
pub fn value(file: &[u8], key: &str) -> Option<String> {
    file.split(|&c| c == b'\n').find_map(|l| l.strip_prefix(key.as_bytes())?.strip_prefix(b"=")).map(|v| text(v.trim_ascii()))
}

pub struct Entry { pub name: String, pub icon: String, pub hidden: bool }
fn entry(id: &str) -> Option<Entry> {
    if id.is_empty() || id.contains('/') { return None; }
    let file = [home("/.local/share/applications"), "/usr/share/applications".into(), home("/.local/share/flatpak/exports/share/applications"),
        "/var/lib/flatpak/exports/share/applications".into(), "/usr/local/share/applications".into(), home("/.config/autostart"), "/etc/xdg/autostart".into()]
        .iter().find_map(|d| read(&format!("{d}/{id}.desktop")))?;
    Some(Entry { name: value(&file, "Name")?, icon: value(&file, "Icon").unwrap_or_default(), hidden: value(&file, "NoDisplay").is_some_and(|v| v == "true") })
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (vec![], 0);
    while i < b.len() {
        let code = b[i..].strip_prefix(b"\\x").and_then(|h| u8::from_str_radix(core::str::from_utf8(h.get(..2)?).ok()?, 16).ok());
        out.push(code.unwrap_or(b[i]));
        i += if code.is_some() { 4 } else { 1 };
    }
    text(&out)
}

/// A systemd unit as an app: its key, desktop entry and whether it belongs to the system or the desktop itself.
pub struct Unit { pub key: String, pub entry: Option<Entry>, pub about: String, pub system: bool, pub shell: bool }
pub fn unit(path: &str) -> Unit {
    let mut parts = path.split('/').filter(|p| !p.is_empty());
    let mut u = Unit { key: "Linux".into(), entry: None, about: "The kernel and its drivers".into(), system: true, shell: false };
    let inside = path.contains("/user@");
    if inside { parts.by_ref().find(|p| p.starts_with("user@")); }
    let Some(name) = parts.find(|p| !p.ends_with(".slice")) else { return u };
    u.system = !inside;
    u.shell = inside && !path.contains("/app.slice/");
    let (stem, scope) = match name.strip_suffix(".scope") { Some(s) => (s, true), None => (name.strip_suffix(".service").unwrap_or(name), false) };
    if stem == "init" { u.key = "systemd".into(); u.about = if inside { "Starts your apps and services" } else { "Starts and supervises everything" }.into(); u.system = true; return u; }
    if stem.starts_with("session-") { u.key = "Login session".into(); u.about = String::new(); u.system = true; return u; }
    let mut id = stem;
    if scope { if let Some((a, b)) = id.rsplit_once('-') { if b.bytes().all(|c| c.is_ascii_hexdigit()) { id = a; } } }
    // D-Bus names its services by connection: dbus-:1.2-NAME@0
    if let Some(s) = id.strip_prefix("dbus-:") { id = s.split_once('-').map_or(s, |p| p.1); }
    let id = id.split('@').next().unwrap_or(id);
    let app = id.strip_prefix("app-");
    let id = unescape(app.unwrap_or(id));
    let bare = id.strip_prefix("plasma-").unwrap_or(&id);
    u.entry = entry(&id).or_else(|| entry(id.split_once('-')?.1)).or_else(|| if u.system { None } else { entry(&format!("org.kde.{bare}")) });
    u.about = ["/etc/systemd/", "/usr/lib/systemd/"].iter().find_map(|d| {
        let kind = if inside { "user" } else { "system" };
        let file = name.split_once('@').map_or(name.into(), |(a, _)| format!("{a}@.service"));
        value(&read(&format!("{d}{kind}/{file}"))?, "Description")
    }).filter(|s| !s.contains('%')).unwrap_or_default();
    u.key = bare.into();
    u
}

/// A process in plain words, and what it was started as.
pub fn process(comm: &str, args: &[&[u8]]) -> String {
    // Firefox and Chromium join their arguments with spaces.
    let split: Vec<&[u8]>;
    let args = match args { [one] if sys::find(one, b" -").is_some() && !one.contains(&b'\\') => { split = one.split(|&c| c == b' ').collect(); &split } _ => args };
    let path = args.first().copied().unwrap_or_default();
    let has = |k: &str| args.iter().find_map(|a| a.strip_prefix(k.as_bytes())).map(text);
    // Firefox puts a content process's kind in its short name, cut to 15 letters.
    let kind = match comm {
        "Isolated Web Co" | "webIsolated" => "Websites", "Isolated Servic" => "Website in the background", "Web Content" => "Spare, for the next tab",
        "WebExtensions" => "Extensions", "Privileged Cont" => "Built-in pages", "RDD Process" => "Media decoding", "Socket Process" => "Network",
        "Utility Process" => "Audio and helpers", "forkserver" => "Process starter", "crashhelper" => "Crash reporter", "GPU Process" => "Graphics", _ => "",
    };
    if !kind.is_empty() && base(path).starts_with(b"firefox") || comm == "crashhelper" { return kind.into(); }
    // Chromium and Electron say it on the command line.
    if let Some(kind) = has("--type=") {
        let sub = has("--utility-sub-type=").unwrap_or_default();
        let (service, _) = sub.split_once('.').unwrap_or((&sub, ""));
        return match (kind.as_str(), service) {
            ("renderer", _) => "Window or tab".into(), ("gpu-process", _) => "Graphics".into(), ("zygote", _) => "Process starter".into(),
            ("broker", _) => "Graphics helper".into(), ("crashpad-handler", _) => "Crash reporter".into(), (_, "network") => "Network".into(), (_, "audio") => "Audio".into(),
            (_, "storage") => "Storage".into(), (_, "") => kind, (_, s) => format!("Helper: {s}"),
        };
    }
    // Windows programs keep their path; one called Game.exe is better known by its folder.
    if path.contains(&b'\\') {
        let path = text(path);
        let mut parts = path.trim_end().rsplit('\\');
        let exe = parts.next().unwrap_or_default();
        let folder = parts.next().unwrap_or_default();
        let stem = exe.rsplit_once('.').map_or(exe, |p| p.0);
        return if ["game", "launcher", "main", "start", "app"].contains(&stem.to_ascii_lowercase().as_str()) && !folder.is_empty() { format!("{exe} ({folder})") } else { exe.into() };
    }
    let name = text(base(path).strip_prefix(b"-").unwrap_or(base(path)));
    let name = name.split(' ').next().unwrap_or_default().trim_end_matches(':');
    // Interpreters: the script is what matters.
    if ["python", "node", "bash", "sh", "perl", "ruby", "java", "bun", "deno"].iter().any(|i| name.strip_prefix(i).is_some_and(|r| r.bytes().all(|c| c.is_ascii_digit() || c == b'.'))) {
        if let Some(s) = args[1..].iter().take_while(|a| !matches!(**a, b"-c" | b"-e" | b"--eval" | b"-m")).find(|a| !a.starts_with(b"-") && !a.is_empty() && !a.contains(&b'\n')) {
            return format!("{} ({name})", text(base(s)));
        }
    }
    if name.is_empty() || name.contains(['/', '[']) { comm.into() } else { name.into() }
}
