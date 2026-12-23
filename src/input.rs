use std::thread;

use enigo::{Button, Coordinate, Direction, Enigo, Mouse, Settings};
use serde::Deserialize;
use tokio::sync::mpsc;

/// Normalized pointer events sent from the Android PWA over WebRTC DataChannel.
/// `x` and `y` are in `[0.0, 1.0]` relative to the currently displayed video area.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum InputEvent {
    Move { x: f64, y: f64 },
    Down { x: f64, y: f64, #[serde(default)] button: MouseButton },
    Up { x: f64, y: f64, #[serde(default)] button: MouseButton },
    Click { x: f64, y: f64, #[serde(default)] button: MouseButton },
    Cancel,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl From<MouseButton> for Button {
    fn from(b: MouseButton) -> Self {
        match b {
            MouseButton::Left => Button::Left,
            MouseButton::Right => Button::Right,
            MouseButton::Middle => Button::Middle,
        }
    }
}

/// Spawns a dedicated OS thread that owns `Enigo` (which is `!Send` on some platforms)
/// and processes incoming pointer events with low latency.
pub fn spawn_input_thread(
    mut rx: mpsc::Receiver<InputEvent>,
    origin_x: i32,
    origin_y: i32,
    fallback_w: u32,
    fallback_h: u32,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("input-emulation".to_owned())
        .spawn(move || {
            let mut enigo = match Enigo::new(&Settings::default()) {
                Ok(e) => e,
                Err(err) => {
                    tracing::error!("Failed to initialize Enigo mouse controller: {err}");
                    tracing::error!("Mouse input emulation is disabled until this is resolved.");
                    // Drain channel so senders don't stall.
                    while rx.blocking_recv().is_some() {}
                    return;
                }
            };

            let (disp_w, disp_h) = match enigo.main_display() {
                Ok((w, h)) if w > 0 && h > 0 => (w, h),
                _ => (fallback_w.max(1) as i32, fallback_h.max(1) as i32),
            };
            tracing::info!(
                "Input thread ready (display mapping: {}x{} at offset {},{})",
                disp_w,
                disp_h,
                origin_x,
                origin_y
            );

            let mut left_down = false;
            let mut right_down = false;
            let mut middle_down = false;

            while let Some(first_event) = rx.blocking_recv() {
                let mut batch = vec![first_event];
                // Opportunistically drain queued events so we can collapse stale hover/move bursts
                // without ever dropping Down/Up/Cancel transitions.
                while batch.len() < 64 {
                    match rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(_) => break,
                    }
                }

                // Coalesce consecutive Move events when queue backs up (> 12 events)
                // to keep latency near zero while preserving smooth strokes under normal load.
                let coalesce_moves = batch.len() > 12;
                let mut pending_move: Option<(f64, f64)> = None;

                for ev in batch {
                    match ev {
                        InputEvent::Move { x, y } => {
                            if coalesce_moves {
                                pending_move = Some((x, y));
                            } else {
                                move_abs(&mut enigo, x, y, origin_x, origin_y, disp_w, disp_h);
                            }
                        }
                        InputEvent::Down { x, y, button } => {
                            pending_move = None;
                            move_abs(&mut enigo, x, y, origin_x, origin_y, disp_w, disp_h);
                            set_button_state(&mut enigo, button, true, &mut left_down, &mut right_down, &mut middle_down);
                        }
                        InputEvent::Up { x, y, button } => {
                            pending_move = None;
                            move_abs(&mut enigo, x, y, origin_x, origin_y, disp_w, disp_h);
                            set_button_state(&mut enigo, button, false, &mut left_down, &mut right_down, &mut middle_down);
                        }
                        InputEvent::Click { x, y, button } => {
                            pending_move = None;
                            move_abs(&mut enigo, x, y, origin_x, origin_y, disp_w, disp_h);
                            let b: Button = button.into();
                            if let Err(e) = enigo.button(b, Direction::Press) {
                                tracing::debug!("Click press failed: {e}");
                            }
                            if let Err(e) = enigo.button(b, Direction::Release) {
                                tracing::debug!("Click release failed: {e}");
                            }
                        }
                        InputEvent::Cancel => {
                            pending_move = None;
                            release_all(&mut enigo, &mut left_down, &mut right_down, &mut middle_down);
                        }
                    }
                }

                if let Some((x, y)) = pending_move {
                    move_abs(&mut enigo, x, y, origin_x, origin_y, disp_w, disp_h);
                }
            }

            // Ensure no mouse buttons remain stuck down on shutdown.
            release_all(&mut enigo, &mut left_down, &mut right_down, &mut middle_down);
            tracing::info!("Input thread exited cleanly.");
        })
        .expect("failed to spawn input thread")
}

fn move_abs(
    enigo: &mut Enigo,
    norm_x: f64,
    norm_y: f64,
    origin_x: i32,
    origin_y: i32,
    disp_w: i32,
    disp_h: i32,
) {
    if !norm_x.is_finite() || !norm_y.is_finite() {
        return;
    }
    let nx = norm_x.clamp(0.0, 1.0);
    let ny = norm_y.clamp(0.0, 1.0);
    let max_x = (disp_w - 1).max(0) as f64;
    let max_y = (disp_h - 1).max(0) as f64;
    let px = origin_x + (nx * max_x).round() as i32;
    let py = origin_y + (ny * max_y).round() as i32;
    if let Err(e) = enigo.move_mouse(px, py, Coordinate::Abs) {
        tracing::debug!("move_mouse({px}, {py}) failed: {e}");
    }
}

fn set_button_state(
    enigo: &mut Enigo,
    button: MouseButton,
    pressed: bool,
    left_down: &mut bool,
    right_down: &mut bool,
    middle_down: &mut bool,
) {
    let flag = match button {
        MouseButton::Left => left_down,
        MouseButton::Right => right_down,
        MouseButton::Middle => middle_down,
    };
    if *flag == pressed {
        return;
    }
    let dir = if pressed {
        Direction::Press
    } else {
        Direction::Release
    };
    if let Err(e) = enigo.button(button.into(), dir) {
        tracing::debug!("button({button:?}, {dir:?}) failed: {e}");
    } else {
        *flag = pressed;
    }
}

fn release_all(
    enigo: &mut Enigo,
    left_down: &mut bool,
    right_down: &mut bool,
    middle_down: &mut bool,
) {
    if *left_down {
        let _ = enigo.button(Button::Left, Direction::Release);
        *left_down = false;
    }
    if *right_down {
        let _ = enigo.button(Button::Right, Direction::Release);
        *right_down = false;
    }
    if *middle_down {
        let _ = enigo.button(Button::Middle, Direction::Release);
        *middle_down = false;
    }
}
