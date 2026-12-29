//! Asking a tool how it is (part 3).

use crate::config::ToolConfig;
use crate::{http, AGREEMENT};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

/// The fields of `/health` that the app uses.
#[derive(Debug, Clone, Deserialize)]
pub struct Health {
    pub agreement: u32,
    pub tool: String,
    pub version: String,
    pub status: String,
    pub safe_mode: bool,
    /// Parts of it may be missing while the status is not `ok`, and then it is not read.
    #[serde(default, deserialize_with = "whole_or_none")]
    pub store: Option<Store>,
    #[serde(default)]
    pub last_use: Option<String>,
    #[serde(default)]
    pub unsent: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// The Mac that the rows without a Mac belong to: docs/mac-agreement.md. Only there once this Mac has joined, or was joined.
    #[serde(default)]
    pub old_rows_mac: Option<String>,
    /// Only the stand-in says this. With it in a real tool's place, the app is a test copy.
    #[serde(default)]
    pub stand_in: bool,
}

fn whole_or_none<'a, D: serde::Deserializer<'a>>(d: D) -> Result<Option<Store>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).ok())
}

/// What a tool says about its store.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Store {
    pub version: i64,
    #[serde(default)]
    pub counts: BTreeMap<String, i64>,
}

/// Not healthy, and why, as a part of a sentence.
#[derive(Debug, Clone, PartialEq)]
pub enum Miss {
    /// It did not answer.
    Silent(String),
    /// It answered, and that was not what the app expects.
    Wrong(String),
}

impl Miss {
    pub fn why(self) -> String {
        match self {
            Miss::Silent(s) | Miss::Wrong(s) => s,
        }
    }
}

/// Ask both addresses. Healthy means healthy on both.
pub fn check(t: &ToolConfig, wait: Duration) -> Result<Health, String> {
    both(t, wait, false).map_err(Miss::why)
}

/// The same for a tool in a trial, which must say that it is in safe mode.
pub fn check_trial(t: &ToolConfig, wait: Duration) -> Result<Health, Miss> {
    both(t, wait, true)
}

fn both(t: &ToolConfig, wait: Duration, safe: bool) -> Result<Health, Miss> {
    let at = [
        SocketAddr::from((Ipv4Addr::LOCALHOST, t.port)),
        SocketAddr::from((Ipv6Addr::LOCALHOST, t.port)),
    ];
    let [a, b] = std::thread::scope(|s| {
        at.map(|at| s.spawn(move || ask(t, at, wait, safe)))
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err(Miss::Silent("the check itself failed".into())))
            })
    });
    a.and(b)
}

fn ask(t: &ToolConfig, at: SocketAddr, wait: Duration, safe: bool) -> Result<Health, Miss> {
    let m = http::get(at, &t.host(), "/health", wait).map_err(|e| {
        Miss::Silent(match e.kind() {
            std::io::ErrorKind::TimedOut => format!("no answer in {} s", wait.as_secs_f32()),
            _ => format!("no answer: {e}"),
        })
    })?;
    let h: Health = serde_json::from_slice(&m.body)
        .map_err(|_| Miss::Wrong(format!("its health answer could not be read ({})", m.first)))?;
    judge(t, m.code(), h, safe).map_err(Miss::Wrong)
}

fn judge(t: &ToolConfig, code: Option<u16>, h: Health, safe: bool) -> Result<Health, String> {
    if h.status != "ok" || code != Some(200) {
        return Err(h
            .error
            .unwrap_or_else(|| format!("it says it is {}", h.status)));
    }
    if h.agreement != AGREEMENT {
        return Err(format!(
            "it follows agreement {}, not {AGREEMENT}",
            h.agreement
        ));
    }
    if h.tool != t.name {
        return Err(format!("{} answered instead", h.tool));
    }
    if let Some(v) = t.version.as_ref().filter(|v| **v != h.version) {
        return Err(format!("it is version {}, not {v}", h.version));
    }
    if h.safe_mode != safe {
        let not = if safe { "not " } else { "" };
        return Err(format!("it is {not}in safe mode"));
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn healthy_means_what_the_app_expects() {
        let mut t: ToolConfig =
            serde_json::from_str(r#"{"name":"floor","title":"F","port":1,"program":"f"}"#).unwrap();
        let good =
            r#"{"agreement":1,"tool":"floor","version":"0.4.0","status":"ok","safe_mode":false}"#;
        let say = |t: &ToolConfig, code, from: &str, to: &str| {
            assert!(good.contains(from));
            judge(
                t,
                Some(code),
                serde_json::from_str(&good.replace(from, to)).unwrap(),
                false,
            )
            .map(|h| h.version)
        };
        assert_eq!(say(&t, 200, "", ""), Ok("0.4.0".into()));
        assert!(say(&t, 503, "", "").is_err());
        assert!(say(&t, 200, "\"ok\"", "\"failing\"")
            .unwrap_err()
            .contains("failing"));
        assert!(say(&t, 200, "\"floor\"", "\"other\"")
            .unwrap_err()
            .contains("other answered"));
        assert!(say(&t, 200, "false", "true")
            .unwrap_err()
            .contains("safe mode"));
        assert!(say(&t, 200, "\"agreement\":1", "\"agreement\":2").is_err());
        let trial = |safe: &str| {
            let h = serde_json::from_str(&good.replace("false", safe)).unwrap();
            judge(&t, Some(200), h, true).map(|_| ())
        };
        assert_eq!(trial("true"), Ok(()));
        assert_eq!(trial("false"), Err("it is not in safe mode".into()));
        t.version = Some("0.5.0".into());
        assert!(say(&t, 200, "", "")
            .unwrap_err()
            .contains("version 0.4.0, not 0.5.0"));
    }
}
