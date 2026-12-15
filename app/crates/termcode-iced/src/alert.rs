//! "Claude needs you" and "Claude finished" (prototype DESIGN.md §8): the sound through
//! `termcode_chat::tones` and a desktop notification (notify-send on Linux, a toast on Windows),
//! both fire-and-forget. With TERMCODE_MUTE=1 (every test launch) neither reaches the speakers or
//! the desktop: each becomes a line in the log (title only), so the schedule can still be checked.

use std::process::Stdio;

use termcode_chat::tones;

fn muted() -> bool {
    std::env::var_os("TERMCODE_MUTE").is_some_and(|v| v == "1")
}

/// Plays the settings' sound (the tone, or the custom file when `tone` is None and `file` given).
pub fn sound(s: &tones::Settings, file: Option<&std::path::Path>) {
    if s.mute {
        return;
    }
    if muted() {
        crate::log::info!("alerts", "sound {} (TERMCODE_MUTE)", s.tone.map_or("custom", tones::Tone::name));
        return;
    }
    let played = match (s.tone, file) {
        (Some(t), _) => tones::play(t),
        (None, Some(f)) => tones::play_file(f),
        (None, None) => tones::play(tones::Tone::Chime),
    };
    if let Err(e) = played {
        crate::log::warn!("alerts", "sound didn't play: {e}");
    }
}

/// A desktop notification. Mute doesn't stop it (§8); TERMCODE_MUTE does.
pub fn notify(title: &str, body: &str) {
    if muted() {
        // Not its words: a title can name a tab, and a tab's name can come from its conversation.
        crate::log::info!("alerts", "notification ({} chars; TERMCODE_MUTE)", title.len() + body.len());
        return;
    }
    let spawned = if cfg!(windows) {
        toast(title, body)
    } else {
        termcode_core::platform::command("notify-send")
            .args(["--app-name=throbac", title, body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };
    match spawned {
        // Reaped on a thread so it never lingers as a zombie.
        Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
        Err(e) => crate::log::warn!("alerts", "notification didn't show: {e}"),
    }
}

/// Windows: a toast from "throbac", shown by Windows PowerShell through the WinRT toast API.
/// Windows shows toasts only from an app id it knows: throbac registers its own under the user's
/// classes (name and icon), the way unpackaged apps do. Title and body travel as environment
/// variables, never inside the script, so no text can change what it runs.
fn toast(title: &str, body: &str) -> std::io::Result<std::process::Child> {
    const SCRIPT: &str = r#"
$key = 'HKCU:\Software\Classes\AppUserModelId\throbac'
if (-not (Test-Path $key)) { New-Item -Path $key -Force | Out-Null }
Set-ItemProperty -Path $key -Name DisplayName -Value 'throbac'
if ($env:TC_ICON) { Set-ItemProperty -Path $key -Name IconUri -Value $env:TC_ICON }
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml('<toast><visual><binding template="ToastGeneric"><text></text><text></text></binding></visual><audio silent="true"/></toast>')
$t = $xml.GetElementsByTagName('text')
$t.Item(0).AppendChild($xml.CreateTextNode($env:TC_TITLE)) | Out-Null
$t.Item(1).AppendChild($xml.CreateTextNode($env:TC_BODY)) | Out-Null
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('throbac').Show((New-Object Windows.UI.Notifications.ToastNotification $xml))
"#;
    let root = std::env::var_os("SystemRoot").map_or_else(|| std::path::PathBuf::from(r"C:\Windows"), std::path::PathBuf::from);
    let mut cmd = termcode_core::platform::command(root.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", SCRIPT])
        .env("TC_TITLE", title)
        .env("TC_BODY", body)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(icon) = toast_icon() {
        cmd.env("TC_ICON", icon);
    }
    cmd.spawn()
}

/// The icon toasts show: throbac's 48 px picture, written once to `%LOCALAPPDATA%\throbac`.
fn toast_icon() -> Option<std::path::PathBuf> {
    let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("throbac");
    let path = dir.join("throbac.png");
    let png = include_bytes!("../../../../launcher/throbac-48.png");
    if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(png.len() as u64) {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, png).ok()?;
    }
    Some(path)
}
