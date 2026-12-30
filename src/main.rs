#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "synthetic-fixtures")]
compile_error!("The desktop app must always use real VaM detection; build validation separately.");

use anyhow::{Result, bail};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};
use varrecomp::{
    app::{App, controller::window_size, i18n::Language},
    branding, platform,
    state::StateStore,
};

fn diagnostic(directory: &Path, message: &str) -> Result<()> {
    fs::create_dir_all(directory)?;
    let path = directory.join("diagnostic-rust.log");
    if fs::metadata(&path).is_ok_and(|meta| meta.len() > 2 * 1024 * 1024) {
        let previous = directory.join("diagnostic-rust.log.1");
        // This only rotates this application's own diagnostic log.
        if previous.exists() {
            fs::remove_file(&previous)?;
        }
        fs::rename(&path, previous)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    writeln!(file, "{now} {message}")?;
    file.flush()?;
    Ok(())
}

#[derive(Debug, PartialEq)]
struct WindowPlacement {
    position: [f32; 2],
    inner_size: [f32; 2],
    minimum_size: [f32; 2],
}

/// Fit logical saved dimensions to a real display's physical work area, including
/// decorations. The first monitor is the current display, used if a saved display
/// has been disconnected. Small/high-DPI displays may need less than the normal
/// minimum, otherwise the title bar and lower controls could be unreachable.
fn restored_window_placement(
    saved: [f32; 2],
    logical_size: [f32; 2],
    current_scale: f32,
    frame: [f32; 2],
    monitors: &[([f32; 4], f32)],
) -> Option<WindowPlacement> {
    if !current_scale.is_finite()
        || current_scale <= 0.0
        || saved
            .iter()
            .chain(logical_size.iter())
            .chain(frame.iter())
            .any(|n| !n.is_finite())
        || logical_size.iter().any(|n| *n <= 0.0)
        || frame.iter().any(|n| *n < 0.0)
    {
        return None;
    }
    let mut chosen = None;
    let mut best_overlap = -1.0;
    for &(bounds, scale) in monitors {
        if !scale.is_finite()
            || scale <= 0.0
            || bounds.iter().any(|n| !n.is_finite())
            || bounds[2] <= bounds[0] + 32.0
            || bounds[3] <= bounds[1] + 32.0
        {
            continue;
        }
        let size = logical_size.map(|n| n * scale);
        let overlap = ((saved[0] + size[0]).min(bounds[2]) - saved[0].max(bounds[0])).max(0.0)
            * ((saved[1] + size[1]).min(bounds[3]) - saved[1].max(bounds[1])).max(0.0);
        if overlap > best_overlap {
            chosen = Some((bounds, scale));
            best_overlap = overlap;
        }
    }
    let (bounds, scale) = chosen?;
    let frame = frame.map(|n| n * scale / current_scale);
    let available = [bounds[2] - bounds[0] - 16.0, bounds[3] - bounds[1] - 16.0];
    let maximum = [
        (available[0] - frame[0]).max(1.0),
        (available[1] - frame[1]).max(1.0),
    ];
    let inner_size = [
        (logical_size[0] * scale).min(maximum[0]),
        (logical_size[1] * scale).min(maximum[1]),
    ];
    let position = varrecomp::app::controller::clamp_window_position_pixels(
        saved,
        [inner_size[0] + frame[0], inner_size[1] + frame[1]],
        &[bounds],
    )?;
    Some(WindowPlacement {
        position,
        inner_size,
        minimum_size: [
            (900.0 * scale).min(maximum[0]),
            (600.0 * scale).min(maximum[1]),
        ],
    })
}

fn normal_run() -> Result<()> {
    let directory = StateStore::default_directory()?;
    let _instance = platform::single_instance(&directory)?;
    let store = StateStore::new(directory.clone());
    let size = window_size(&store.load_app());
    let panic_directory = directory.clone();
    std::panic::set_hook(Box::new(move |info| {
        let _ = diagnostic(&panic_directory, &format!("PANIC: {info}"));
    }));
    let diagnostic_warning = diagnostic(
        &directory,
        concat!("Starting VARrecomp ", env!("VARRECOMP_DISPLAY_VERSION")),
    )
    .err()
    .map(|error| format!("{error:#}"));
    eframe::run_native(
        concat!("VARrecomp ", env!("VARRECOMP_DISPLAY_VERSION")),
        branding::native_options(size),
        Box::new(move |cc| {
            let mut app = App::new(cc, store);
            if let Some(error) = diagnostic_warning {
                app.controller.log_localized(
                    format!(
                        "Diagnostic logging is unavailable; the app can still run. Details: {error}"
                    ),
                    format!(
                        "진단 기록을 저장할 수 없지만 앱은 계속 사용할 수 있습니다. 상세: {error}"
                    ),
                    "warning",
                );
            }
            if let Some(window) = cc.winit_window() {
                let saved = app.controller.window_position_pixels.or_else(|| {
                    app.controller
                        .window_position
                        .map(|position| position.map(|value| value * window.scale_factor() as f32))
                });
                let saved = saved.or_else(|| {
                    window
                        .outer_position()
                        .ok()
                        .map(|p| [p.x as f32, p.y as f32])
                });
                if let Some(saved) = saved {
                    let current = window.current_monitor().map(|m| m.position());
                    let mut monitors: Vec<_> = window
                        .available_monitors()
                        .map(|monitor| {
                            let point = monitor.position();
                            let size = monitor.size();
                            let bounds = platform::monitor_work_area_at([point.x, point.y])
                                .unwrap_or([
                                    point.x as f32,
                                    point.y as f32,
                                    point.x as f32 + size.width as f32,
                                    point.y as f32 + size.height as f32,
                                ]);
                            (
                                Some(point) != current,
                                bounds,
                                monitor.scale_factor() as f32,
                            )
                        })
                        .collect();
                    monitors.sort_by_key(|m| m.0);
                    let monitors: Vec<_> = monitors
                        .into_iter()
                        .map(|(_, bounds, scale)| (bounds, scale))
                        .collect();
                    let outer = window.outer_size();
                    let inner = window.inner_size();
                    let frame = [
                        outer.width.saturating_sub(inner.width) as f32,
                        outer.height.saturating_sub(inner.height) as f32,
                    ];
                    if let Some(placement) = restored_window_placement(
                        saved,
                        size,
                        window.scale_factor() as f32,
                        frame,
                        &monitors,
                    ) && let Ok(mut position) = window.outer_position()
                    {
                        position.x = placement.position[0].round() as i32;
                        position.y = placement.position[1].round() as i32;
                        window.set_outer_position(position);
                        let mut minimum = inner;
                        minimum.width = placement.minimum_size[0].floor() as u32;
                        minimum.height = placement.minimum_size[1].floor() as u32;
                        window.set_min_inner_size(Some(minimum));
                        let mut restored = inner;
                        restored.width = placement.inner_size[0].floor() as u32;
                        restored.height = placement.inner_size[1].floor() as u32;
                        let _ = window.request_inner_size(restored);
                    }
                }
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| anyhow::anyhow!("Could not start the desktop window: {error}"))?;
    Ok(())
}

fn dispatch(args: &[String]) -> Result<()> {
    match args {
        [] => normal_run(),
        [command] if command == "--version" => {
            println!("VARrecomp {}", varrecomp::DISPLAY_VERSION);
            Ok(())
        }
        _ => bail!("Usage: \"{}\" [--version]", platform::EXE_NAME),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Automated paths must never fall back to a normal profile or modal alert.
    let automated = !args.is_empty();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(&args)))
        .unwrap_or_else(|_| {
            Err(anyhow::anyhow!(
                "An unexpected internal error occurred; processing stopped"
            ))
        });
    if let Err(error) = result {
        if automated {
            eprintln!("{error:#}");
        } else {
            let directory = StateStore::default_directory();
            let language = directory
                .as_ref()
                .ok()
                .map(|directory| {
                    let settings = StateStore::new(directory.to_owned()).load_app();
                    Language::from_code(settings["language"].as_str().unwrap_or("en"))
                })
                .unwrap_or_default();
            let log = match directory {
                Ok(directory) => record_startup_failure(&directory, &format!("{error:#}")),
                Err(error) => Err(format!("{error:#}")),
            };
            platform::show_message(
                &startup_error_message(&format!("{error:#}"), &log, language),
                true,
            );
        }
        std::process::exit(1);
    }
}

/// The ordinary UI handles operation errors inline. This is the minimal fallback
/// when the native application cannot run; no image/renderer initialization here.
fn record_startup_failure(directory: &Path, error: &str) -> std::result::Result<PathBuf, String> {
    diagnostic(directory, &format!("ERROR: {error}"))
        .map(|()| directory.join("diagnostic-rust.log"))
        .map_err(|error| format!("{error:#}"))
}

fn startup_error_message(
    error: &str,
    log: &std::result::Result<PathBuf, String>,
    language: Language,
) -> String {
    // Keep the local error log intact, but don't echo the entire error chain
    // or a second, potentially path-bearing I/O error in the dialog.
    let summary: String = error
        .split(['\r', '\n', '\0'])
        .next()
        .unwrap_or_default()
        .chars()
        .take(400)
        .collect();
    let diagnostic = match log {
        Ok(location) => {
            // Use an Explorer-ready path without the Windows account name.
            let display = std::env::var_os("LOCALAPPDATA")
                .filter(|base| !base.is_empty())
                .and_then(|base| location.strip_prefix(base).ok())
                .map(|path| Path::new("%LOCALAPPDATA%").join(path));
            format!(
                "{} {}",
                language.pick("Diagnostic log saved:", "진단 기록 저장 위치:"),
                display.as_ref().unwrap_or(location).display()
            )
        }
        Err(_) => language
            .pick(
                "The diagnostic log could not be saved. Any existing log may be out of date.",
                "진단 기록을 저장하지 못했습니다. 기존 기록에 이번 오류가 없을 수 있습니다.",
            )
            .to_owned(),
    };
    format!(
        "{}\n\n{summary}\n\n{diagnostic}\n\n{}",
        language.pick(
            "VARrecomp could not start or continue.",
            "VARrecomp를 시작하거나 계속 실행하지 못했습니다."
        ),
        language.pick(
            "This message or log may contain local paths. Hide user names, file names and paths before sharing.",
            "이 메시지나 기록에 로컬 경로가 포함될 수 있습니다. 공유 전에 사용자명·파일명·경로를 가려 주세요.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn startup_uses_only_the_native_window_size() {
        assert_eq!(
            window_size(&json!({"geometry":"1200x800-100+50"})),
            [1180.0, 780.0]
        );
        assert_eq!(
            window_size(&json!({"window_size":[99999,99999]})),
            [3840.0, 2160.0]
        );
        assert_eq!(window_size(&json!({"window_size":[]})), [1180.0, 780.0]);
        assert_eq!(
            window_size(&json!({"window_size":[1920,1080]})),
            [1920.0, 1080.0]
        );
        assert_eq!(
            window_size(&json!({"window_size":[2560,1440]})),
            [2560.0, 1440.0]
        );
    }
    #[test]
    fn invalid_arguments_never_launch_window() {
        assert!(dispatch(&["--smoke-test=invalid".into()]).is_err());
        for (command, count) in [
            ("--test-api", 2),
            ("--smoke-test", 1),
            ("--gui-smoke-test", 2),
            ("--create-shortcut", 1),
        ] {
            let mut args = vec![command.to_string()];
            args.resize(count + 1, String::new());
            assert!(dispatch(&args).is_err());
        }
    }
    #[test]
    fn startup_failure_is_plain_bounded_text_in_selected_language() {
        let en = startup_error_message(
            "Graphics initialization failed",
            &Ok(PathBuf::from("diagnostic-rust.log")),
            Language::English,
        );
        let ko = startup_error_message(
            "Graphics initialization failed",
            &Ok(PathBuf::from("diagnostic-rust.log")),
            Language::Korean,
        );
        assert!(en.contains("VARrecomp could not"));
        assert!(ko.contains("VARrecomp를"));
        assert!(ko.contains("Graphics initialization failed"));
        assert!(ko.contains("diagnostic-rust.log"));
        assert!(
            startup_error_message(
                &"가".repeat(5000),
                &Ok(PathBuf::from("log")),
                Language::Korean
            )
            .chars()
            .count()
                < 1200
        );
    }

    #[test]
    fn startup_dialog_warns_before_sharing_and_omits_secondary_errors() {
        let error = "Could not start.\nPrivate details: C:\\private\\sample.var";
        for language in [Language::English, Language::Korean] {
            for log in [
                Ok(PathBuf::from("diagnostic-rust.log")),
                Err("C:\\private\\log-error.txt".to_owned()),
            ] {
                let message = startup_error_message(error, &log, language);
                assert!(message.contains("Could not start."));
                assert!(message.contains(language.pick("before sharing", "공유 전에")));
                assert!(!message.contains("private"));
            }
        }
    }

    #[test]
    fn startup_error_only_claims_a_log_when_the_error_was_written() {
        let temporary = tempfile::tempdir().unwrap();
        let saved = record_startup_failure(temporary.path(), "synthetic startup failure");
        assert!(
            fs::read_to_string(saved.as_ref().unwrap())
                .unwrap()
                .contains("ERROR: synthetic startup failure")
        );
        let message = startup_error_message("synthetic startup failure", &saved, Language::English);
        assert!(message.contains("Diagnostic log saved:"));

        let log_path = saved.as_ref().unwrap();
        let previous = fs::read(log_path).unwrap();
        let _locked = platform::read_guard(log_path, false).unwrap();
        let stale = record_startup_failure(temporary.path(), "this error cannot be appended");
        assert!(stale.is_err());
        assert_eq!(fs::read(log_path).unwrap(), previous);
        assert!(
            startup_error_message("new failure", &stale, Language::English)
                .contains("Any existing log may be out of date")
        );

        let blocked = temporary.path().join("blocked");
        fs::create_dir(&blocked).unwrap();
        // A directory in place of the log forces append failure without changing
        // user permissions, normal profile data, or any actual VAR file.
        fs::create_dir(blocked.join("diagnostic-rust.log")).unwrap();
        let failed = record_startup_failure(&blocked, "synthetic write failure");
        assert!(failed.is_err());
        for language in [Language::English, Language::Korean] {
            let message = startup_error_message("synthetic write failure", &failed, language);
            assert!(message.contains(language.pick("could not be saved", "저장하지 못했습니다")));
            assert!(
                !message.contains(language.pick("Diagnostic log saved:", "진단 기록 저장 위치:"))
            );
        }
    }

    #[test]
    fn window_restores_large_size_when_actual_work_area_has_room() {
        let placement = restored_window_placement(
            [100.0, 100.0],
            [1920.0, 1080.0],
            1.0,
            [16.0, 40.0],
            &[([0.0, 0.0, 3840.0, 2120.0], 1.0)],
        )
        .unwrap();
        assert_eq!(placement.inner_size, [1920.0, 1080.0]);
        assert_eq!(placement.position, [100.0, 100.0]);
    }

    #[test]
    fn window_fits_taskbar_work_area_after_display_disconnect() {
        let placement = restored_window_placement(
            [4000.0, 2000.0],
            [2560.0, 1440.0],
            1.0,
            [16.0, 40.0],
            &[([0.0, 0.0, 1920.0, 1040.0], 1.0)],
        )
        .unwrap();
        assert_eq!(placement.inner_size, [1888.0, 984.0]);
        assert_eq!(placement.position, [8.0, 8.0]);
    }

    #[test]
    fn window_uses_negative_secondary_display_and_its_dpi() {
        let placement = restored_window_placement(
            [-2500.0, 40.0],
            [1200.0, 800.0],
            1.0,
            [16.0, 40.0],
            &[
                ([0.0, 0.0, 1920.0, 1040.0], 1.0),
                ([-3840.0, 0.0, 0.0, 2120.0], 2.0),
            ],
        )
        .unwrap();
        assert_eq!(placement.inner_size, [2400.0, 1600.0]);
        assert_eq!(placement.position, [-2500.0, 40.0]);
    }

    #[test]
    fn small_high_dpi_work_area_remains_accessible() {
        let placement = restored_window_placement(
            [0.0, 0.0],
            [1180.0, 780.0],
            2.0,
            [32.0, 80.0],
            &[([0.0, 0.0, 1600.0, 860.0], 2.0)],
        )
        .unwrap();
        assert_eq!(placement.inner_size, [1552.0, 764.0]);
        assert_eq!(placement.minimum_size, placement.inner_size);
        assert_eq!(placement.position, [8.0, 8.0]);
        assert!(
            restored_window_placement(
                [0.0, 0.0],
                [1180.0, 780.0],
                0.0,
                [32.0, 80.0],
                &[([0.0, 0.0, 1600.0, 860.0], 2.0)]
            )
            .is_none()
        );
    }
}
