//! Protocol — text command parser and JSON response formatter.
//!
//! Implements the PLATO Wire Protocol v0.1 specification.
//! All responses are single-line JSON objects with a `type` field.
//! A reading that is not a finite number is sent as `null`.

#[cfg(not(feature = "std"))]
use alloc::{format, string::String, string::ToString, vec::Vec};

use crate::engine::PlatoEngine;
use crate::tick::Tick;

/// Text made safe to put between quotes in JSON.
pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn error(message: &str) -> String {
    format!("{{\"type\":\"error\",\"message\":\"{}\"}}", escape(message))
}

fn data(tick: &Tick) -> String {
    let pairs: Vec<String> = tick
        .data
        .iter()
        .map(|(name, value)| {
            if value.is_finite() {
                format!("\"{}\":{:.4}", escape(name), value)
            } else {
                format!("\"{}\":null", escape(name))
            }
        })
        .collect();
    pairs.join(",")
}

/// Handles text protocol commands for a PlatoEngine.
pub struct ProtocolHandler;

impl ProtocolHandler {
    /// Parse and execute a text command against the engine.
    /// Returns a JSON response string per PLATO Wire Protocol v0.1.
    pub fn handle(engine: &mut PlatoEngine, command: &str) -> String {
        let cmd = command.trim();

        // Handle multi-word commands first
        if cmd == "alarm list" {
            return Self::format_alarm_list(engine);
        }
        if cmd.starts_with("alarm set ") {
            // There is no way to build a condition from text. Do not ack it.
            return error("alarm set is not supported: add alarms in code");
        }

        let parts: Vec<&str> = cmd.splitn(3, ' ').collect();

        match parts.first().copied() {
            Some("tick") => Self::format_tick(engine.tick()),
            Some("history") => {
                let n: usize = parts.get(1).and_then(|s| s.parse().ok()).unwrap_or(10);
                Self::format_history(engine, n)
            }
            Some("actuator") => match (parts.get(1), parts.get(2)) {
                (Some(name), Some(value)) => Self::set_actuator(engine, name, value)
                    .unwrap_or_else(|| error(&format!("invalid actuator value: {value}"))),
                _ => error("usage: actuator <name> <value>"),
            },
            Some("subscribe") => {
                engine.subscribe();
                format!(
                    "{{\"type\":\"subscribed\",\"tick_hz\":{:.1}}}",
                    engine.tick_hz
                )
            }
            Some("unsubscribe") => {
                engine.unsubscribe();
                "{\"type\":\"unsubscribed\"}".to_string()
            }
            Some("help") => Self::format_help(),
            Some("quit") => "{\"type\":\"bye\"}".to_string(),
            // Backward compat: bare <name> <value> as actuator command
            Some(name) if !name.is_empty() => parts
                .get(1)
                .and_then(|value| Self::set_actuator(engine, name, value))
                .unwrap_or_else(|| error(&format!("unknown command: {cmd}"))),
            _ => error("empty command"),
        }
    }

    /// `None` if `value` is not a finite number. Nothing is set then.
    fn set_actuator(engine: &mut PlatoEngine, name: &str, value: &str) -> Option<String> {
        let value = value.parse::<f64>().ok().filter(|v| v.is_finite())?;
        Some(match engine.set_actuator(name, value) {
            Ok(true) => format!(
                "{{\"type\":\"ack\",\"command\":\"actuator\",\"name\":\"{}\",\"value\":{:.4}}}",
                escape(name),
                value
            ),
            Ok(false) => error(&format!("actuator '{name}' rejected value {value}")),
            Err(e) => error(&e),
        })
    }

    fn format_tick(tick: &Tick) -> String {
        format!(
            "{{\"type\":\"tick\",\"t\":{:.3},\"seq\":{},\"data\":{{{}}}}}",
            tick.timestamp,
            tick.index,
            data(tick)
        )
    }

    fn format_history(engine: &PlatoEngine, n: usize) -> String {
        let ticks: Vec<String> = engine
            .history(n)
            .iter()
            .map(|tick| {
                format!(
                    "{{\"t\":{:.3},\"seq\":{},\"data\":{{{}}}}}",
                    tick.timestamp,
                    tick.index,
                    data(tick)
                )
            })
            .collect();
        format!(
            "{{\"type\":\"history\",\"count\":{},\"ticks\":[{}]}}",
            ticks.len(),
            ticks.join(",")
        )
    }

    fn format_alarm_list(engine: &PlatoEngine) -> String {
        // With no reading, or a bad one, no alarm can be called idle.
        let unknown = engine
            .latest()
            .map(|tick| crate::alarm::cannot_judge(&tick.data))
            .unwrap_or(true);
        let alarms: Vec<String> = engine
            .alarms
            .iter()
            .map(|a| {
                let state = match &a.state {
                    _ if unknown => "unknown",
                    crate::alarm::AlarmState::Idle => "idle",
                    crate::alarm::AlarmState::Active { .. } => "active",
                    crate::alarm::AlarmState::Cooldown { .. } => "cooldown",
                };
                format!(
                    "{{\"id\":\"{}\",\"condition\":\"\",\"cooldown_sec\":{},\"last_triggered\":null,\"state\":\"{}\"}}",
                    escape(&a.name),
                    a.cooldown_ticks,
                    state
                )
            })
            .collect();
        format!(
            "{{\"type\":\"alarm_list\",\"alarms\":[{}]}}",
            alarms.join(",")
        )
    }

    fn format_help() -> String {
        "{\"type\":\"help\",\"commands\":[\"tick\",\"history [N]\",\"actuator <name> <value>\",\"alarm list\",\"subscribe\",\"unsubscribe\",\"help\",\"quit\"]}".to_string()
    }
}
