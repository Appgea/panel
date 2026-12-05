#[cfg(target_os = "macos")]
const RULE_FILE: &str = "/etc/sudoers.d/appgea-panel-lid";

#[cfg(target_os = "macos")]
fn pmset_arg(on: bool) -> &'static str {
    if on {
        "1"
    } else {
        "0"
    }
}

#[cfg(target_os = "macos")]
fn sleep_disabled() -> Result<bool, String> {
    let out = crate::platform::command("/usr/bin/pmset")
        .arg("-g")
        .output()
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text
        .lines()
        .find_map(|line| line.trim().strip_prefix("SleepDisabled"))
        .is_some_and(|value| value.trim() == "1"))
}

#[cfg(target_os = "macos")]
fn set_with_password(on: bool) -> Result<(), String> {
    let user = std::env::var("USER").unwrap_or_default();
    if user.is_empty() || !user.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err(format!("Unexpected user name {user:?}."));
    }
    let rule = format!(
        "{user} ALL=(root) NOPASSWD: /usr/bin/pmset -a disablesleep 0, /usr/bin/pmset -a disablesleep 1"
    );
    let script = format!(
        "f=$(/usr/bin/mktemp) && printf '%s\\n' '{rule}' > \"$f\" && /usr/sbin/visudo -cf \"$f\" >/dev/null \
         && /usr/bin/install -m 0440 -o root -g wheel \"$f\" {RULE_FILE}; /bin/rm -f \"$f\"; \
         /usr/bin/pmset -a disablesleep {}",
        pmset_arg(on)
    );
    let escaped = script.replace('\\', "\\\\").replace('"', "\\\"");
    let apple = format!(
        "do shell script \"{escaped}\" with prompt \"Appgea Panel needs your password once to control sleep with the lid closed.\" with administrator privileges"
    );
    let out = crate::platform::command("/usr/bin/osascript")
        .args(["-e", &apple])
        .output()
        .map_err(|error| error.to_string())?;
    if out.status.success() {
        if std::path::Path::new(RULE_FILE).exists() {
            return Ok(());
        }
        return Err("Switched, but the no-password rule did not install. Panel will ask for the password again next time.".into());
    }
    let error = String::from_utf8_lossy(&out.stderr);
    if error.contains("-128") {
        Err("Cancelled. Nothing changed.".into())
    } else {
        Err(error.trim().to_string())
    }
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn lid_awake_read() -> Result<bool, String> {
    crate::off_main(sleep_disabled).await
}

#[cfg(target_os = "macos")]
#[tauri::command]
pub async fn lid_awake_set(on: bool) -> Result<bool, String> {
    crate::off_main(move || {
        let quiet = crate::platform::command("/usr/bin/sudo")
            .args(["-n", "/usr/bin/pmset", "-a", "disablesleep", pmset_arg(on)])
            .output()
            .is_ok_and(|out| out.status.success());
        if !quiet {
            set_with_password(on)?;
        }
        sleep_disabled()
    })
    .await
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn lid_awake_read() -> Result<bool, String> {
    Err("Only on macOS.".into())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn lid_awake_set(_on: bool) -> Result<bool, String> {
    Err("Only on macOS.".into())
}
