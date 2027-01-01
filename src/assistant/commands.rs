use super::{masked_question, tr, valid_command};
use std::fmt::Write;
use std::time::Instant;
use uuid::Uuid;

pub struct CommandIdea {
    pub id: Uuid,
    pub purpose: String,
    pub risk: String,
    pub command: String,
    created: Instant,
    pub skipped: bool,
    pub output: Option<CommandResult>,
}

pub struct CommandResult {
    pub command: String,
    pub status: Option<i64>,
    pub text: String,
    pub checked: bool,
}

impl CommandIdea {
    pub fn remaining(&self) -> u64 {
        300u64.saturating_sub(self.created.elapsed().as_secs())
    }

    pub fn parse(text: &str) -> Vec<Self> {
        let mut commands = Vec::new();
        let lines = text.lines().collect::<Vec<_>>();
        let mut inside = false;
        for (i, &line) in lines.iter().enumerate() {
            if !line.starts_with("```") {
                continue;
            }
            if inside {
                if line == "```" {
                    inside = false;
                }
                continue;
            }
            inside = true;
            if line != "```sh" || lines.get(i + 2) != Some(&"```") {
                continue;
            }
            let command = lines[i + 1];
            if !valid_command(command) || commands.iter().any(|c: &Self| c.command == command) {
                continue;
            }
            let mut context = lines[..i].iter().rev().filter(|l| !l.trim().is_empty());
            let risk = context
                .next()
                .and_then(|l| l.strip_prefix("Risk:"))
                .unwrap_or_default();
            let purpose = context
                .next()
                .and_then(|l| l.strip_prefix("Purpose:"))
                .unwrap_or(command);
            commands.push(Self {
                id: Uuid::new_v4(),
                purpose: purpose.trim().to_owned(),
                risk: risk.trim().to_owned(),
                command: command.to_owned(),
                created: Instant::now(),
                skipped: false,
                output: None,
            });
            if commands.len() == 5 {
                break;
            }
        }
        commands
    }
}

#[derive(Default)]
pub struct CommandPlan {
    steps: Vec<CommandIdea>,
    previous: usize,
}

impl CommandPlan {
    pub fn replace(&mut self, commands: Vec<CommandIdea>, log_sent: bool) {
        if log_sent {
            self.steps.clear();
        } else {
            self.steps.retain(|step| step.output.is_some());
        }
        self.previous = self.steps.len();
        self.steps.extend(commands);
    }

    pub fn steps(&self) -> &[CommandIdea] {
        &self.steps
    }

    pub fn current(&self) -> &[CommandIdea] {
        &self.steps[self.previous..]
    }

    pub fn completed(&self) -> usize {
        self.current()
            .iter()
            .position(|step| !step.skipped && step.output.is_none())
            .map_or(self.steps.len(), |index| self.previous + index)
    }

    pub fn next_step(&self) -> Option<&CommandIdea> {
        self.steps.get(self.completed())
    }

    fn pending(&mut self, id: Uuid) -> Option<&mut CommandIdea> {
        let index = self.completed();
        self.steps.get_mut(index).filter(|step| step.id == id)
    }

    pub fn skip(&mut self, id: Uuid) {
        if let Some(step) = self.pending(id) {
            step.skipped = true;
        }
    }

    pub fn finish(&mut self, id: Uuid, command: &str, status: Option<i64>, text: &str, key: &str) {
        if let Some(step) = self.pending(id) {
            step.output = Some(CommandResult {
                command: masked_question(command, key),
                status,
                text: masked_question(text, key),
                checked: true,
            });
        }
    }

    pub fn toggle(&mut self, id: Uuid) {
        if let Some(result) = self
            .steps
            .iter_mut()
            .find(|step| step.id == id)
            .and_then(|step| step.output.as_mut())
        {
            result.checked = !result.checked;
        }
    }

    pub fn selected(&self) -> usize {
        self.steps
            .iter()
            .filter(|step| step.output.as_ref().is_some_and(|r| r.checked))
            .count()
    }

    pub fn log(&self) -> Option<String> {
        if self.next_step().is_some() || self.selected() == 0 {
            return None;
        }
        let mut log = tr("Continue using this command log:").to_owned();
        for (i, step) in self.steps.iter().enumerate() {
            let Some(result) = step.output.as_ref().filter(|r| r.checked) else {
                continue;
            };
            let code = result
                .status
                .map(|code| code.to_string())
                .unwrap_or_else(|| "?".into());
            let _ = write!(
                log,
                "\n\n{}. $ {}\nexit: {code}\n{}",
                i + 1,
                result.command,
                result.text
            );
        }
        Some(log)
    }
}
