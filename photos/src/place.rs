//! A place by its name, for `search --near NAME`. iCloud says where an item
//! was taken as coordinates and names no place, and Photos keeps no list of
//! places of its own: the name is asked of Lastbook, the offline library,
//! whose `lastbook place NAME` answers from a worldwide index on this
//! computer with no network. Without Lastbook a place is asked for by its
//! coordinates.
//!
//! The name is one argument of a program started with no shell, and never an
//! option. What comes back is another program's output: read up to a bound,
//! within a few seconds, its numbers held to the globe and its words cut to
//! a line.

use std::io::{self, Read};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// The program asked, found on `PATH`.
pub const PROGRAM: &str = "lastbook";

/// How long it may take. It answers in well under a second.
const PATIENCE: Duration = Duration::from_secs(5);

/// The most of its answer that is read.
const MOST: u64 = 1 << 20;

/// The places of an answer that are looked at.
const PLACES: usize = 20;

/// A name or a detail is one line of at most this many characters.
const LINE: usize = 80;

/// A name asked for is at most this long, in bytes.
pub const NAME_MOST: usize = 200;

/// A place Lastbook knows.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// Its name (`Ubud`).
    pub name: String,
    /// Where that is (`Bali, Indonesia`); empty when Lastbook says none.
    pub detail: String,
    pub lat: f64,
    pub lon: f64,
    /// Whether the name asked for is this place's name, not only part of it.
    pub exact: bool,
}

impl Place {
    /// `Ubud, Bali, Indonesia`.
    pub fn full(&self) -> String {
        if self.detail.is_empty() {
            self.name.clone()
        } else {
            format!("{}, {}", self.name, self.detail)
        }
    }
}

/// What a name came to: the place used, and the others of that very name
/// elsewhere, which the caller may have meant.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub place: Place,
    pub others: Vec<Place>,
}

/// Why a name came to no place.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Lastbook is not installed.
    Missing,
    /// It knows no place of that name.
    Unknown,
    /// It did not answer as it should: why.
    Failed(String),
}

/// One line of at most [`LINE`] characters, with no control character.
fn line(text: &str) -> String {
    let flat: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    flat.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(LINE)
        .collect()
}

/// A place of the answer, where it is one: a name and a point on the globe.
fn place(v: &Value) -> Option<Place> {
    let name = line(v.get("name")?.as_str()?);
    let lat = v.get("lat")?.as_f64().filter(|d| d.is_finite())?;
    let lon = v.get("lon")?.as_f64().filter(|d| d.is_finite())?;
    if name.is_empty() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some(Place {
        name,
        detail: v.get("detail").and_then(Value::as_str).map(line).unwrap_or_default(),
        lat,
        lon,
        exact: v.get("match").and_then(Value::as_str) == Some("exact"),
    })
}

/// The place an answer of `lastbook place` names: its first exact match,
/// else its first place.
pub fn chosen(answer: &[u8]) -> Result<Found, Failure> {
    let v: Value = serde_json::from_slice(answer).map_err(|_| Failure::Failed("its answer is not JSON".into()))?;
    let listed = v
        .get("places")
        .and_then(Value::as_array)
        .ok_or_else(|| Failure::Failed("its answer lists no places".into()))?;
    let places: Vec<Place> = listed.iter().take(PLACES).filter_map(place).collect();
    let first = places
        .iter()
        .position(|p| p.exact)
        .or(if places.is_empty() { None } else { Some(0) });
    let Some(first) = first else {
        return Err(if listed.is_empty() {
            Failure::Unknown
        } else {
            Failure::Failed("its answer names no place with coordinates".into())
        });
    };
    let place = places[first].clone();
    let others = places
        .iter()
        .enumerate()
        .filter(|(i, p)| *i != first && place.exact && p.exact && p.detail != place.detail)
        .map(|(_, p)| p.clone())
        .collect();
    Ok(Found { place, others })
}

/// Asks Lastbook for the place named `name`.
pub fn named(name: &str) -> Result<Found, Failure> {
    // Never an option of the program's, whatever the caller checked.
    if name.is_empty() || name.starts_with('-') || name.len() > NAME_MOST || name.chars().any(char::is_control) {
        return Err(Failure::Unknown);
    }
    let mut child = match Command::new(PROGRAM)
        .arg("place")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(Failure::Missing),
        Err(e) => return Err(Failure::Failed(format!("it could not be run: {e}"))),
    };
    let out = child.stdout.take().expect("piped");
    let (said, heard) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut answer = Vec::new();
        let _ = out.take(MOST).read_to_end(&mut answer);
        let _ = said.send(answer);
    });
    let patience = icloud_session::mock_url()
        .and_then(|_| std::env::var("ICLOUD_PHOTOS_PLACE_PATIENCE_MS").ok())
        .and_then(|s| s.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(PATIENCE);
    let until = Instant::now() + patience;
    let stop = |child: &mut std::process::Child, why: String| {
        let _ = child.kill();
        let _ = child.wait();
        Err(Failure::Failed(why))
    };
    let late = || format!("it did not answer within {} seconds", patience.as_secs());
    let Ok(answer) = heard.recv_timeout(patience) else {
        return stop(&mut child, late());
    };
    if answer.len() as u64 >= MOST {
        return stop(&mut child, "its answer is too long".into());
    }
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(5)),
            Ok(None) => return stop(&mut child, late()),
            Err(e) => return stop(&mut child, format!("it could not be waited for: {e}")),
        }
    };
    if !status.success() {
        return Err(Failure::Failed(match status.code() {
            Some(code) => format!("it exited with {code}"),
            None => "it was stopped".into(),
        }));
    }
    chosen(&answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_exact_match_is_used_and_the_others_of_that_name_are_named() {
        let answer = br#"{"query":"Springfield","places":[
            {"name":"Springfield Gardens","detail":"New York, United States","lat":40.66,"lon":-73.76,"match":"partial"},
            {"name":"Springfield","detail":"Illinois, United States","lat":39.8,"lon":-89.64,"match":"exact"},
            {"name":"Springfield","detail":"Missouri, United States","lat":37.2,"lon":-93.3,"match":"exact"},
            {"name":"Springfield","detail":"Illinois, United States","lat":39.81,"lon":-89.65,"match":"exact"}]}"#;
        let found = chosen(answer).unwrap();
        assert_eq!(found.place.full(), "Springfield, Illinois, United States");
        assert_eq!((found.place.lat, found.place.lon), (39.8, -89.64));
        let others: Vec<String> = found.others.iter().map(Place::full).collect();
        assert_eq!(others, ["Springfield, Missouri, United States"]);
    }

    #[test]
    fn with_no_exact_match_the_first_place_is_used_alone() {
        let answer = br#"{"places":[{"name":"Ubud Kaja","lat":-8.5,"lon":115.26,"match":"partial"},
            {"name":"Ubud Kelod","detail":"Bali","lat":-8.52,"lon":115.26,"match":"partial"}]}"#;
        let found = chosen(answer).unwrap();
        assert_eq!((found.place.full().as_str(), found.place.exact), ("Ubud Kaja", false));
        assert!(found.others.is_empty());
    }

    #[test]
    fn what_is_read_is_held_to_the_globe_and_to_a_line() {
        let long = "n".repeat(300);
        let answer = serde_json::json!({"places": [
            null, 7, {"name": "No point"}, {"name": "", "lat": 1, "lon": 1},
            {"name": "Off", "lat": 91, "lon": 0, "match": "exact"},
            {"name": "Off", "lat": 0, "lon": -181, "match": "exact"},
            {"name": "Text", "lat": "1", "lon": "1", "match": "exact"},
            {"name": format!("{long}\n<b>x</b>"), "detail": 7, "lat": -90, "lon": 180, "match": "EXACT"},
        ]})
        .to_string();
        let found = chosen(answer.as_bytes()).unwrap();
        assert_eq!(found.place.name, "n".repeat(80));
        assert_eq!((found.place.detail.as_str(), found.place.exact), ("", false));
        assert_eq!((found.place.lat, found.place.lon), (-90.0, 180.0));
    }

    #[test]
    fn nothing_found_is_unknown_and_anything_else_is_a_failure() {
        assert_eq!(chosen(br#"{"query":"x","places":[]}"#), Err(Failure::Unknown));
        for answer in [
            &b"half a li"[..],
            b"",
            b"[]",
            br#"{"places":"none"}"#,
            br#"{"places":[{"name":"Nowhere"}]}"#,
        ] {
            assert!(
                matches!(chosen(answer), Err(Failure::Failed(_))),
                "{}",
                String::from_utf8_lossy(answer)
            );
        }
    }

    #[test]
    fn a_name_that_is_an_option_or_none_is_never_asked() {
        for name in ["", "-x", "--help", "a\nb"] {
            assert_eq!(named(name), Err(Failure::Unknown), "{name:?}");
        }
        assert_eq!(named(&"n".repeat(NAME_MOST + 1)), Err(Failure::Unknown));
    }
}
