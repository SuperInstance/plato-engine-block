//! Alarm — condition-based rules with cooldowns.

#[cfg(not(feature = "std"))]
use alloc::{boxed::Box, string::String};

/// True when a reading is missing or is not a finite number.
pub(crate) fn cannot_judge(data: &[(String, f64)]) -> bool {
    data.is_empty() || data.iter().any(|(_, value)| !value.is_finite())
}

/// An alarm condition callback: receives latest tick data, returns true to fire.
pub type AlarmCondition = Box<dyn Fn(&[(String, f64)]) -> bool + Send + Sync>;

/// State of an alarm.
#[derive(Debug, Clone, PartialEq)]
pub enum AlarmState {
    /// Alarm is idle (not triggered, or cooldown expired).
    Idle,
    /// Alarm is active (currently triggered).
    Active { since_tick: u64 },
    /// Alarm is in cooldown (recently fired, waiting).
    Cooldown { until_tick: u64 },
}

/// An alarm rule with condition and cooldown.
pub struct AlarmRule {
    pub name: String,
    pub condition: AlarmCondition,
    /// Minimum ticks between alarm fires.
    pub cooldown_ticks: u64,
    /// Current state.
    pub state: AlarmState,
    /// Tick when the alarm last fired (for cooldown tracking).
    pub last_fired_tick: u64,
}

impl AlarmRule {
    pub fn new(name: impl Into<String>, condition: AlarmCondition, cooldown_ticks: u64) -> Self {
        AlarmRule {
            name: name.into(),
            condition,
            cooldown_ticks,
            state: AlarmState::Idle,
            last_fired_tick: 0,
        }
    }

    /// Evaluate the alarm condition against tick data.
    /// Returns true if the alarm fires.
    ///
    /// A missing or non-finite reading counts as a breach, whatever the
    /// condition says. The state is `Active` whenever there is a breach. A
    /// breach that starts during the cooldown fires when the cooldown is over,
    /// if it is still there.
    pub fn evaluate(&mut self, data: &[(String, f64)], current_tick: u64) -> bool {
        let condition = (self.condition)(data);
        let triggered = condition || cannot_judge(data);
        let cooled = self.last_fired_tick.saturating_add(self.cooldown_ticks);

        let fire = match self.state {
            AlarmState::Idle if triggered => {
                self.state = AlarmState::Active {
                    since_tick: current_tick,
                };
                true
            }
            AlarmState::Idle => false,
            AlarmState::Active { since_tick } if triggered => {
                // Not announced yet: it started during a cooldown.
                self.last_fired_tick < since_tick && current_tick >= cooled
            }
            AlarmState::Active { .. } => {
                self.state = AlarmState::Cooldown {
                    until_tick: current_tick.saturating_add(self.cooldown_ticks),
                };
                false
            }
            AlarmState::Cooldown { until_tick } if triggered => {
                self.state = AlarmState::Active {
                    since_tick: current_tick,
                };
                current_tick >= until_tick
            }
            AlarmState::Cooldown { until_tick } => {
                if current_tick >= until_tick {
                    self.state = AlarmState::Idle;
                }
                false
            }
        };
        if fire {
            self.last_fired_tick = current_tick;
        }
        fire
    }

    /// Reset alarm to idle.
    pub fn reset(&mut self) {
        self.state = AlarmState::Idle;
    }
}

impl core::fmt::Debug for AlarmRule {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AlarmRule")
            .field("name", &self.name)
            .field("cooldown_ticks", &self.cooldown_ticks)
            .field("state", &self.state)
            .finish()
    }
}
