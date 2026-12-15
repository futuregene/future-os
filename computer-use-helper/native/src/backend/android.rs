use crate::backend::{Backend, CapturedFrame, MouseButton, ScreenBounds, StatusInfo};
use crate::protocol::{HelperError, Permissions};
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

/// Android helper backend. It runs on the device (Termux, adb shell, or a
/// rooted shell) and drives the phone through the platform's `screencap` and
/// `input` shell commands. No extra Android app or accessibility service is
/// required; when direct invocation lacks permission the helper falls back to
/// `su -c` if a root shell is available.
pub struct AndroidBackend {
    probe: Option<Result<(u32, u32), String>>,
}

impl Default for AndroidBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl AndroidBackend {
    pub fn new() -> Self {
        Self { probe: None }
    }

    fn probe_display(&mut self) -> Result<(u32, u32), HelperError> {
        if let Some(cached) = &self.probe {
            return cached
                .clone()
                .map_err(|e| HelperError::new("permission_denied", e));
        }
        let result = self.screencap_png().and_then(|bytes| {
            let image = image::load_from_memory(&bytes)
                .map_err(|e| format!("could not decode screencap PNG: {e}"))?;
            Ok((image.width(), image.height()))
        });
        self.probe = Some(result.clone());
        result.map_err(|e| {
            HelperError::new(
                "permission_denied",
                format!(
                    "Android screen capture is not permitted for this process ({e}). Run the helper as the shell user (adb shell), grant root/su access, or run from a rooted shell."
                ),
            )
        })
    }

    fn screencap_png(&self) -> Result<Vec<u8>, String> {
        let out = run_android_command("screencap", &["-p"]).map_err(|e| e.to_string())?;
        if out.stdout.is_empty() {
            return Err("screencap returned no image data".into());
        }
        Ok(out.stdout)
    }

    fn screen_size(&mut self) -> (f64, f64) {
        match self.probe_display() {
            Ok((w, h)) => (w as f64, h as f64),
            Err(_) => (1080.0, 2400.0),
        }
    }
}

impl Backend for AndroidBackend {
    fn platform(&self) -> &'static str {
        "android"
    }

    fn status(&mut self) -> Result<StatusInfo, HelperError> {
        let (w, h) = self.probe_display()?;
        Ok(StatusInfo {
            permissions: Permissions {
                screen_recording: true,
                accessibility: true,
                secure_input: false,
            },
            screen_width: w as i32,
            screen_height: h as i32,
        })
    }

    fn frontmost(&mut self) -> Result<Value, HelperError> {
        let output = run_android_command("dumpsys", &["window"])
            .or_else(|_| run_android_command("dumpsys", &["activity", "activities"]))
            .map_err(|e| HelperError::new("frontmost_failed", e.to_string()))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let package = parse_active_package(&text).unwrap_or_default();
        Ok(json!({
            "app": package,
            "bundleId": package,
            "pid": 0,
        }))
    }

    fn capture(&mut self) -> Result<CapturedFrame, HelperError> {
        let bytes = self
            .screencap_png()
            .map_err(|e| HelperError::new("capture_failed", e))?;
        let image = image::load_from_memory(&bytes)
            .map_err(|e| HelperError::new("capture_failed", format!("decode screencap: {e}")))?
            .to_rgba8();
        let width = image.width();
        let height = image.height();
        if width == 0 || height == 0 {
            return Err(HelperError::new(
                "capture_failed",
                "screencap returned an empty image",
            ));
        }
        self.probe = Some(Ok((width, height)));
        Ok(CapturedFrame {
            image,
            bounds: ScreenBounds {
                x: 0.0,
                y: 0.0,
                width: width as f64,
                height: height as f64,
            },
        })
    }

    fn click(
        &mut self,
        x: f64,
        y: f64,
        button: MouseButton,
        count: u32,
    ) -> Result<(), HelperError> {
        let xi = x.round().max(0.0) as i64;
        let yi = y.round().max(0.0) as i64;
        match button {
            MouseButton::Right => {
                // Android has no right click; a long press is the closest
                // touchscreen equivalent and opens context menus.
                run_android_command(
                    "input",
                    &[
                        "swipe",
                        &xi.to_string(),
                        &yi.to_string(),
                        &xi.to_string(),
                        &yi.to_string(),
                        "700",
                    ],
                )
                .map_err(cmd_error)?;
            }
            MouseButton::Left => {
                for i in 0..count.max(1) {
                    if i > 0 {
                        std::thread::sleep(Duration::from_millis(90));
                    }
                    run_android_command("input", &["tap", &xi.to_string(), &yi.to_string()])
                        .map_err(cmd_error)?;
                }
            }
        }
        Ok(())
    }

    fn drag(&mut self, x1: f64, y1: f64, x2: f64, y2: f64) -> Result<(), HelperError> {
        run_android_command(
            "input",
            &[
                "swipe",
                &x1.round().max(0.0).to_string(),
                &y1.round().max(0.0).to_string(),
                &x2.round().max(0.0).to_string(),
                &y2.round().max(0.0).to_string(),
                "300",
            ],
        )
        .map_err(cmd_error)?;
        Ok(())
    }

    fn scroll(&mut self, point: Option<(f64, f64)>, dy: i32, dx: i32) -> Result<(), HelperError> {
        let (w, h) = self.screen_size();
        let (cx, cy) = point.unwrap_or((w / 2.0, h / 2.0));
        if dy != 0 {
            // Positive dy scrolls up: the finger drags downwards so content
            // moves down.
            let dist = (dy.abs() as f64).clamp(120.0, h * 0.6);
            let (start_y, end_y) = if dy > 0 {
                ((cy - dist / 2.0).max(1.0), (cy + dist / 2.0).min(h - 1.0))
            } else {
                ((cy + dist / 2.0).min(h - 1.0), (cy - dist / 2.0).max(1.0))
            };
            let cx_s = cx.round().max(0.0).to_string();
            let sx = cx.round().max(0.0).to_string();
            run_android_command(
                "input",
                &[
                    "swipe",
                    &sx,
                    &start_y.round().to_string(),
                    &cx_s,
                    &end_y.round().to_string(),
                    "250",
                ],
            )
            .map_err(cmd_error)?;
        }
        if dx != 0 {
            let dist = (dx.abs() as f64).clamp(120.0, w * 0.6);
            let (start_x, end_x) = if dx > 0 {
                // Positive dx scrolls right: finger moves left so content moves left.
                ((cx + dist / 2.0).min(w - 1.0), (cx - dist / 2.0).max(1.0))
            } else {
                ((cx - dist / 2.0).max(1.0), (cx + dist / 2.0).min(w - 1.0))
            };
            let cy_s = cy.round().max(0.0).to_string();
            run_android_command(
                "input",
                &[
                    "swipe",
                    &start_x.round().to_string(),
                    &cy_s,
                    &end_x.round().to_string(),
                    &cy_s,
                    "250",
                ],
            )
            .map_err(cmd_error)?;
        }
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<(), HelperError> {
        if text.is_empty() {
            return Ok(());
        }
        let parts = text.split('\n');
        let mut first = true;
        for part in parts {
            if !first {
                run_android_command("input", &["keyevent", "KEYCODE_ENTER"]).map_err(cmd_error)?;
            }
            first = false;
            let cleaned = part.trim_end_matches('\r');
            if !cleaned.is_empty() {
                let encoded = cleaned.replace(' ', "%s");
                run_android_command("input", &["text", &encoded]).map_err(cmd_error)?;
            }
        }
        Ok(())
    }

    fn key(&mut self, combo: &str) -> Result<(), HelperError> {
        let codes = parse_android_combo(combo).ok_or_else(|| {
            HelperError::new("bad_request", format!("Unknown key combo: {combo}"))
        })?;
        if codes.len() == 1 {
            run_android_command("input", &["keyevent", &codes[0]]).map_err(cmd_error)?;
        } else {
            let args: Vec<&str> = std::iter::once("keycombination")
                .chain(codes.iter().map(String::as_str))
                .collect();
            run_android_command("input", &args).map_err(cmd_error)?;
        }
        Ok(())
    }
}

fn cmd_error(error: HelperError) -> HelperError {
    error
}

fn android_program(name: &str) -> String {
    let system = Path::new("/system/bin").join(name);
    if system.is_file() {
        system.to_string_lossy().to_string()
    } else {
        name.to_string()
    }
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn run_android_command(program: &str, args: &[&str]) -> Result<Output, HelperError> {
    let program_path = android_program(program);
    let direct = Command::new(&program_path).args(args).output();
    let direct_error = match direct {
        Ok(out) if out.status.success() => return Ok(out),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            format!(
                "{} exited with {}: {}",
                program,
                out.status.code().unwrap_or(-1),
                stderr.trim()
            )
        }
        Err(error) => format!("could not run {program}: {error}"),
    };

    // Termux/app processes do not hold the shell UID needed by screencap/input.
    // On rooted devices fall back to `su -c`, preserving exact arguments with
    // shell quoting. A denied su prompt exits non-zero and we report the
    // original direct error.
    let command_line = std::iter::once(shell_quote(&program_path))
        .chain(args.iter().map(|a| shell_quote(a)))
        .collect::<Vec<_>>()
        .join(" ");
    for su in ["su", "/system/xbin/su", "/system/bin/su"] {
        if let Ok(out) = Command::new(su).args(["-c", &command_line]).output() {
            if out.status.success() {
                return Ok(out);
            }
        }
    }
    Err(HelperError::new("command_failed", direct_error))
}

/// Extract the foreground package from `dumpsys window` or
/// `dumpsys activity activities`.
pub fn parse_active_package(output: &str) -> Option<String> {
    for needles in [
        ["mCurrentFocus="].as_slice(),
        ["topResumedActivity=", "mResumedActivity="].as_slice(),
    ] {
        for needle in needles {
            for line in output.lines() {
                if let Some(pos) = line.find(needle) {
                    let rest = &line[pos + needle.len()..];
                    if let Some(brace) = rest.find('{') {
                        let inside = &rest[brace + 1..];
                        for token in inside.split_whitespace() {
                            if let Some(slash) = token.find('/') {
                                let pkg = &token[..slash];
                                if pkg.contains('.') && pkg != "null" {
                                    return Some(pkg.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn android_keycode(key: &str) -> Option<&'static str> {
    Some(match key {
        "a" => "KEYCODE_A",
        "b" => "KEYCODE_B",
        "c" => "KEYCODE_C",
        "d" => "KEYCODE_D",
        "e" => "KEYCODE_E",
        "f" => "KEYCODE_F",
        "g" => "KEYCODE_G",
        "h" => "KEYCODE_H",
        "i" => "KEYCODE_I",
        "j" => "KEYCODE_J",
        "k" => "KEYCODE_K",
        "l" => "KEYCODE_L",
        "m" => "KEYCODE_M",
        "n" => "KEYCODE_N",
        "o" => "KEYCODE_O",
        "p" => "KEYCODE_P",
        "q" => "KEYCODE_Q",
        "r" => "KEYCODE_R",
        "s" => "KEYCODE_S",
        "t" => "KEYCODE_T",
        "u" => "KEYCODE_U",
        "v" => "KEYCODE_V",
        "w" => "KEYCODE_W",
        "x" => "KEYCODE_X",
        "y" => "KEYCODE_Y",
        "z" => "KEYCODE_Z",
        "0" => "KEYCODE_0",
        "1" => "KEYCODE_1",
        "2" => "KEYCODE_2",
        "3" => "KEYCODE_3",
        "4" => "KEYCODE_4",
        "5" => "KEYCODE_5",
        "6" => "KEYCODE_6",
        "7" => "KEYCODE_7",
        "8" => "KEYCODE_8",
        "9" => "KEYCODE_9",
        "return" | "enter" => "KEYCODE_ENTER",
        "tab" => "KEYCODE_TAB",
        "escape" | "esc" => "KEYCODE_ESCAPE",
        "delete" | "backspace" => "KEYCODE_DEL",
        "forward_delete" => "KEYCODE_FORWARD_DEL",
        "left" => "KEYCODE_DPAD_LEFT",
        "right" => "KEYCODE_DPAD_RIGHT",
        "up" => "KEYCODE_DPAD_UP",
        "down" => "KEYCODE_DPAD_DOWN",
        "home" => "KEYCODE_HOME",
        "back" => "KEYCODE_BACK",
        "recents" | "app_switch" | "overview" => "KEYCODE_APP_SWITCH",
        "search" => "KEYCODE_SEARCH",
        "menu" => "KEYCODE_MENU",
        "power" => "KEYCODE_POWER",
        "volume_up" => "KEYCODE_VOLUME_UP",
        "volume_down" => "KEYCODE_VOLUME_DOWN",
        "mute" => "KEYCODE_VOLUME_MUTE",
        "line_home" => "KEYCODE_MOVE_HOME",
        "end" => "KEYCODE_MOVE_END",
        "pageup" => "KEYCODE_PAGE_UP",
        "pagedown" => "KEYCODE_PAGE_DOWN",
        "space" => "KEYCODE_SPACE",
        "cmd" | "command" | "super" | "win" => "KEYCODE_META_LEFT",
        "shift" => "KEYCODE_SHIFT_LEFT",
        "alt" | "option" => "KEYCODE_ALT_LEFT",
        "ctrl" | "control" => "KEYCODE_CTRL_LEFT",
        "f1" => "KEYCODE_F1",
        "f2" => "KEYCODE_F2",
        "f3" => "KEYCODE_F3",
        "f4" => "KEYCODE_F4",
        "f5" => "KEYCODE_F5",
        "f6" => "KEYCODE_F6",
        "f7" => "KEYCODE_F7",
        "f8" => "KEYCODE_F8",
        "f9" => "KEYCODE_F9",
        "f10" => "KEYCODE_F10",
        "f11" => "KEYCODE_F11",
        "f12" => "KEYCODE_F12",
        "-" => "KEYCODE_MINUS",
        "=" | "+" => "KEYCODE_EQUALS",
        "[" => "KEYCODE_LEFT_BRACKET",
        "]" => "KEYCODE_RIGHT_BRACKET",
        "\\" => "KEYCODE_BACKSLASH",
        ";" => "KEYCODE_SEMICOLON",
        "'" => "KEYCODE_APOSTROPHE",
        "," => "KEYCODE_COMMA",
        "." => "KEYCODE_PERIOD",
        "/" => "KEYCODE_SLASH",
        "`" => "KEYCODE_GRAVE",
        _ => return None,
    })
}

fn parse_android_combo(combo: &str) -> Option<Vec<String>> {
    let mut parts: Vec<String> = combo
        .split('+')
        .filter(|p| !p.is_empty())
        .map(|p| p.to_ascii_lowercase())
        .collect();
    if combo == "+" {
        parts = vec!["shift".into(), "=".into()];
    }
    if parts.is_empty() {
        return None;
    }
    let mut codes = Vec::new();
    for part in parts {
        codes.push(android_keycode(&part)?.to_string());
    }
    Some(codes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_focus_package_lines() {
        let out = "  mCurrentFocus=Window{719e8c4 u0 com.android.chrome/org.chromium.chrome.browser.ChromeTabbedActivity}\n";
        assert_eq!(
            parse_active_package(out).as_deref(),
            Some("com.android.chrome")
        );
        let fallback = "  mCurrentFocus=null\n  topResumedActivity=ActivityRecord{3a6f5f1 u0 cn.futureos.mobile/.MainActivity t1}\n";
        assert_eq!(
            parse_active_package(fallback).as_deref(),
            Some("cn.futureos.mobile")
        );
        assert_eq!(parse_active_package("nothing"), None);
    }

    #[test]
    fn parses_android_key_combos() {
        assert_eq!(
            parse_android_combo("ctrl+a"),
            Some(vec!["KEYCODE_CTRL_LEFT".into(), "KEYCODE_A".into()])
        );
        assert_eq!(
            parse_android_combo("return"),
            Some(vec!["KEYCODE_ENTER".into()])
        );
        assert_eq!(
            parse_android_combo("home"),
            Some(vec!["KEYCODE_HOME".into()])
        );
        assert_eq!(parse_android_combo("cmd+nope"), None);
    }
}
