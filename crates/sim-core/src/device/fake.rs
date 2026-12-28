//! An in-memory Greeter for runner tests. An `android-app` actor whose AVD name
//! starts with `fake` boots one. `fake-slow` and `fake-slow-noboot` wait 300 ms
//! before succeeding and failing respectively, unless cancelled.
//! `fake-noboot` fails to boot, `fake-twin` shows
//! two `greet` buttons, `fake-twin-field` two `name` fields, `fake-list` adds 30 scrollable rows,
//! `fake-keyboard` covers a scrollable city field, `fake-pinned` keeps it in place,
//! `fake-overshoot` scrolls it three times as far as each swipe,
//! `fake-lag` shows a growing part of the typed name in the next three reads,
//! `fake-submit` leaves the page, with its `name` field, one read after typing,
//! `fake-deaf` ignores the first tap on `greet` after launch,
//! `fake-dead` ignores every tap on `greet`,
//! `fake-slide` moves `greet` into place over the first three reads after launch,
//! `fake-offscreen` shows it with an empty frame in those reads instead,
//! `fake-noscreen` never reports a screen frame once launched,
//! `fake-nolog` fails to read the action log,
//! `fake-stuck` repeats a screen read and never finishes shutting down,
//! `fake-leak` is cancelled during boot and then fails to clean up, and
//! `fake-slow-leak` is `fake-slow` that fails to clean up once cancelled.
use super::{DeviceError as Error, Element, Frame, Result, Snapshot};
use serde_json::{Value, json};
use sim_spec::{Grant, Permission};
use std::{cell::RefCell, collections::BTreeMap, time::Duration};
use tokio::sync::watch;

/// A 1x1 PNG.
pub(crate) const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0d, 0x0a, 0x2d, 0xb4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

pub(crate) struct Fake {
    kind: String,
    cancel: watch::Receiver<bool>,
    state: RefCell<State>,
}
enum Field {
    Name,
    City,
}
#[derive(Default)]
struct State {
    launched: bool,
    focused: Option<Field>,
    /// Character index in the focused field. A tap puts it at the start, the worst case
    /// for clearing.
    cursor: usize,
    /// `fake-lag`: what the next reads show instead of `name`, last first.
    stale: Vec<String>,
    /// `fake-submit`: reads left before the `name` field goes, once typed into.
    submit: Option<u8>,
    /// `fake-slide`: reads left before `greet` stops moving.
    slide: u8,
    ignored_greet: bool,
    name: String,
    city: String,
    greeting: String,
    offset: i64,
    log: Vec<String>,
}

impl State {
    fn focused_text(&mut self) -> Option<&mut String> {
        match self.focused {
            Some(Field::Name) => Some(&mut self.name),
            Some(Field::City) => Some(&mut self.city),
            None => None,
        }
    }
}

const CITY_Y: i64 = 160;
const KEYBOARD_Y: i64 = 120;

fn element(id: &str, text: &str, y: f64) -> Element {
    Element {
        id: Some(id.into()),
        text: (!text.is_empty()).then(|| text.into()),
        label: None,
        editable: matches!(id, "name" | "city"),
        enabled: true,
        frame: Frame {
            x: 0.0,
            y,
            width: 100.0,
            height: 10.0,
        },
    }
}

/// Byte offset of character `i`, clamped to the end.
fn byte(s: &str, i: usize) -> usize {
    s.char_indices().nth(i).map_or(s.len(), |(b, _)| b)
}

thread_local! {
    /// Slow boots in flight on this thread, peak in flight, and total cancelled. Each
    /// `#[tokio::test]` runs on its own thread, so tests do not share it.
    pub static SLOW_BOOTS: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
}

impl Fake {
    pub async fn boot(
        spec: &sim_spec::AndroidApp,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<(super::Device, Value)> {
        if matches!(
            spec.avd.as_str(),
            "fake-slow" | "fake-slow-noboot" | "fake-slow-leak"
        ) {
            let (now, peak, cancelled) = SLOW_BOOTS.get();
            SLOW_BOOTS.set((now + 1, peak.max(now + 1), cancelled));
            let waited = tokio::select! {
                biased;
                Ok(_) = cancel.wait_for(|c| *c) => Err(Error::Cancelled),
                () = tokio::time::sleep(Duration::from_millis(300)) => Ok(()),
            };
            let (now, peak, cancelled) = SLOW_BOOTS.get();
            SLOW_BOOTS.set((now - 1, peak, cancelled + usize::from(waited.is_err())));
            if spec.avd == "fake-slow-leak" && waited.is_err() {
                return Err(
                    Error::Cancelled.after_cleanup(Err(Error::Tool("delete", "busy".into())))
                );
            }
            waited?;
        }
        if matches!(spec.avd.as_str(), "fake-noboot" | "fake-slow-noboot") {
            return Err(Error::BootTimeout);
        }
        if spec.avd == "fake-leak" {
            return Err(Error::Cancelled.after_cleanup(Err(Error::Tool("delete", "busy".into()))));
        }
        let fake = Self {
            kind: spec.avd.clone(),
            cancel,
            state: RefCell::default(),
        };
        Ok((super::Device::Fake(fake), json!({"platform":"fake"})))
    }
    fn log(&self, entry: String) {
        self.state.borrow_mut().log.push(entry);
    }
    /// Like the Greeter, it requests only location.
    pub fn permit(&self, permissions: &BTreeMap<Permission, Grant>) -> Result<()> {
        for (p, g) in permissions {
            if *p != Permission::Location {
                return Err(Error::Tool(
                    "permissions",
                    format!("fake does not request {p:?}"),
                ));
            }
            self.log(format!("permit {p:?} {g:?}"));
        }
        Ok(())
    }
    pub fn launch(&self) -> Result<()> {
        let mut s = self.state.borrow_mut();
        *s = State {
            launched: true,
            slide: if matches!(
                self.kind.as_str(),
                "fake-slide" | "fake-offscreen" | "fake-late-slide"
            ) {
                3
            } else {
                0
            },
            log: std::mem::take(&mut s.log),
            ..Default::default()
        };
        s.log.push("launch".into());
        Ok(())
    }
    fn has_city(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "fake-keyboard" | "fake-pinned" | "fake-overshoot"
        )
    }
    pub fn snapshot(&self) -> Snapshot {
        let screen = Frame {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 200.0,
        };
        let mut s = self.state.borrow_mut();
        let name = s.stale.pop().unwrap_or_else(|| s.name.clone());
        if !s.launched {
            return Snapshot {
                screen: Some(screen),
                ..Snapshot::default()
            };
        }
        let mut greet = element("greet", "Greet", 20.0);
        if s.slide > 0 {
            if self.kind == "fake-late-slide" {
                // Stationary through find_still, then the layout changes.
                greet.frame.y = 60.0;
            } else if self.kind == "fake-offscreen" {
                greet.frame = Frame {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                };
            } else {
                greet.frame.y += 10.0 * f64::from(s.slide);
            }
        }
        s.slide = s.slide.saturating_sub(1);
        let mut out = vec![
            element("name", &name, 0.0),
            greet,
            element("greeting", &s.greeting, 40.0),
        ];
        match &mut s.submit {
            Some(0) => out.retain(|e| !e.editable),
            Some(left) => *left -= 1,
            None => {}
        }
        if self.kind == "fake-twin" {
            out.push(element("greet", "Greet", 60.0));
        }
        if self.kind == "fake-twin-field" {
            out.push(element("name", "", 60.0));
        }
        if self.kind == "fake-list" {
            for i in 0..30 {
                let y = (100 + 20 * i - s.offset) as f64;
                let mut row = element(&format!("row-{i}"), &format!("Row {i}"), y);
                row.frame.height = 20.0;
                out.push(row);
            }
        }
        // As on iOS, the tree drops what the keyboard hides.
        let city_y = CITY_Y - s.offset;
        if self.has_city() && (s.focused.is_none() || city_y + 5 < KEYBOARD_Y) {
            out.push(element("city", &s.city, city_y as f64));
        }
        Snapshot {
            screen: (self.kind != "fake-noscreen").then_some(screen),
            keyboard: (self.has_city() && s.focused.is_some()).then_some(Frame {
                y: KEYBOARD_Y as f64,
                height: screen.height - KEYBOARD_Y as f64,
                ..screen
            }),
            elements: out,
            ..Snapshot::default()
        }
    }
    pub fn swipe(&self, (x1, y1): (i64, i64), (x2, y2): (i64, i64)) -> Result<()> {
        self.log(format!("swipe {x1} {y1} {x2} {y2}"));
        if self.kind == "fake-list" {
            let mut s = self.state.borrow_mut();
            s.offset = (s.offset + y1 - y2).clamp(0, 100 + 30 * 20 - 200);
        } else if self.kind == "fake-keyboard" && y1 < KEYBOARD_Y && y2 < KEYBOARD_Y {
            let mut s = self.state.borrow_mut();
            s.offset = (s.offset + y1 - y2).clamp(0, CITY_Y);
        } else if self.kind == "fake-overshoot" && y1 < KEYBOARD_Y && y2 < KEYBOARD_Y {
            // Momentum carries the content three times as far as the finger.
            let mut s = self.state.borrow_mut();
            s.offset = (s.offset + 3 * (y1 - y2)).clamp(0, CITY_Y + 100);
        }
        Ok(())
    }
    pub fn tap(&self, x: i64, y: i64) -> Result<()> {
        self.log(format!("tap {x} {y}"));
        let mut s = self.state.borrow_mut();
        match y {
            5 => {
                s.focused = Some(Field::Name);
                s.cursor = 0;
            }
            // A tap off the top of the screen reaches nothing.
            _ if self.has_city()
                && y >= 0
                && y == CITY_Y + 5 - s.offset
                && (s.focused.is_none() || y < KEYBOARD_Y) =>
            {
                s.focused = Some(Field::City);
                s.cursor = 0;
            }
            25 if self.kind == "fake-dead" || (self.kind == "fake-deaf" && !s.ignored_greet) => {
                s.ignored_greet = true;
            }
            65 if self.kind == "fake-late-slide" => s.greeting = "Other control".into(),
            25 => s.greeting = format!("Hello, {}", s.name),
            _ => s.focused = None,
        }
        Ok(())
    }
    /// `fake-stall`: the keyboard stalls and typing again puts it right.
    /// `fake-stuck`: it stalls and leaves the first letter doubled.
    /// `fake-lossy`: it stalls and typing again deletes the old value too.
    /// `fake-frozen`: it stalls and typing again does not finish.
    pub fn type_text(&self, text: &str) -> Result<bool> {
        self.log(format!("type {text}"));
        if self.kind == "fake-frozen" {
            return Err(Error::KeyboardStalled);
        }
        let doubled = format!("{}{text}", &text[..1]);
        let text = if self.kind == "fake-stuck" {
            &doubled
        } else {
            text
        };
        let mut s = self.state.borrow_mut();
        let cursor = s.cursor;
        if let Some(field) = s.focused_text() {
            if self.kind == "fake-lossy" {
                field.clear();
            }
            field.insert_str(byte(field, cursor), text);
            s.cursor += text.chars().count();
            if self.kind == "fake-lag" {
                let n = s.name.chars().count();
                s.stale = [3, 2, 1]
                    .map(|q| s.name.chars().take(n * q / 4).collect())
                    .into();
            }
            if self.kind == "fake-submit" {
                s.submit = Some(1);
            }
        }
        Ok(matches!(
            self.kind.as_str(),
            "fake-stall" | "fake-stuck" | "fake-lossy"
        ))
    }
    pub fn logs(&self) -> Result<Vec<u8>> {
        if *self.cancel.borrow() {
            return Err(Error::Cancelled);
        }
        if self.kind == "fake-nolog" {
            return Err(Error::Tool("read fake log", "unavailable".into()));
        }
        let mut bytes = Vec::new();
        for entry in &self.state.borrow().log {
            bytes.extend_from_slice(entry.as_bytes());
            bytes.push(b'\n');
        }
        Ok(bytes)
    }
    pub fn press_back(&self) -> Result<()> {
        self.log("back".into());
        self.state.borrow_mut().greeting = "Back pressed".into();
        Ok(())
    }
    pub fn clear_text(&self, n: usize) -> Result<()> {
        self.log(format!("clear {n}"));
        let mut s = self.state.borrow_mut();
        let cursor = s.cursor;
        if let Some(field) = s.focused_text() {
            let start = cursor.saturating_sub(n);
            let (from, to) = (byte(field, start), byte(field, cursor.saturating_add(n)));
            field.replace_range(from..to, "");
            s.cursor = start;
        }
        Ok(())
    }
    pub fn read_retries(&self) -> Vec<String> {
        let stuck = self.kind == "fake-stuck";
        stuck.then(|| "stalled".into()).into_iter().collect()
    }
    pub fn shutdown(&self) -> Result<Value> {
        if self.kind == "fake-stuck" {
            return Err(Error::Tool("stop fake", "still running".into()));
        }
        Ok(json!({"log": self.state.borrow().log}))
    }
}
