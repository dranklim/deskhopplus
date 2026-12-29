// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 Derek Reynolds

//! Autostart record, ladder execution, confirmation, and move self-healing.

use std::fs;
use std::path::PathBuf;

use crate::autostart_ladder::{
    Attempt, Mechanism, Record, after_disabling, after_enabling, name, needs_rewrite, next_attempt,
    note_launch, to_remove,
};

pub trait AutostartPlatform {
    fn current_exe(&mut self) -> String;
    fn launched_by_autostart(&mut self) -> bool;
    fn write(&mut self, mechanism: Mechanism, exe: &str) -> bool;
    fn reads_back(&mut self, mechanism: Mechanism, exe: &str) -> bool;
    fn remove(&mut self, mechanism: Mechanism);

    fn log(&mut self, _message: &str) {}
}

pub struct Autostart<P: AutostartPlatform> {
    directory: PathBuf,
    platform: P,
    record: Record,
}

impl<P: AutostartPlatform> Autostart<P> {
    pub fn new(directory: impl Into<PathBuf>, platform: P) -> Self {
        Self {
            directory: directory.into(),
            platform,
            record: Record::default(),
        }
    }

    pub fn record(&self) -> &Record {
        &self.record
    }

    pub fn platform(&self) -> &P {
        &self.platform
    }

    pub fn platform_mut(&mut self) -> &mut P {
        &mut self.platform
    }

    pub fn start(&mut self) {
        self.load();
        let launched = self.platform.launched_by_autostart();
        let noted = note_launch(&self.record, launched);
        if noted.confirmed != self.record.confirmed {
            self.record = noted;
            self.save();
            self.platform.log(&format!(
                "autostart confirmed: this launch came from the {}",
                name(self.record.mechanism)
            ));
        }

        let current = self.platform.current_exe();
        if needs_rewrite(&self.record, &current) {
            let previous = self.record.mechanism;
            self.platform.log(&format!(
                "the helper has moved since autostart was set up; rewriting the {}",
                name(previous)
            ));
            self.platform.remove(previous);
            if self.platform.write(previous, &current)
                && self.platform.reads_back(previous, &current)
            {
                self.record.exe_path = current;
                self.record.confirmed = false;
                self.save();
            } else {
                self.platform.remove(previous);
                self.platform.log(&format!(
                    "rewriting the {} failed; trying the ladder again",
                    name(previous)
                ));
                self.enable();
            }
        }
    }

    pub fn enable(&mut self) {
        let exe = self.platform.current_exe();
        let mut refused = Vec::new();
        let mut attempts = Vec::new();
        loop {
            let rung = next_attempt(&refused);
            if rung == Mechanism::None {
                break;
            }
            let mut took = self.platform.write(rung, &exe);
            if took && !self.platform.reads_back(rung, &exe) {
                self.platform.remove(rung);
                took = false;
            }
            attempts.push(Attempt {
                mechanism: rung,
                registered: took,
            });
            self.platform.log(&format!(
                "autostart {}: {}",
                if took { "registered" } else { "refused" },
                name(rung)
            ));
            if took {
                break;
            }
            refused.push(rung);
        }

        self.record = after_enabling(&attempts, &exe);
        self.save();
        if self.record.mechanism == Mechanism::None {
            self.platform.log(
                "every autostart mechanism was refused; the helper still works when started by hand",
            );
        }
    }

    pub fn disable(&mut self) {
        let registered = to_remove(&self.record);
        if registered != Mechanism::None {
            self.platform.remove(registered);
            self.platform
                .log(&format!("autostart removed: {}", name(registered)));
        }
        self.record = after_disabling();
        self.save();
    }

    fn record_path(&self) -> PathBuf {
        self.directory.join("autostart")
    }

    fn load(&mut self) {
        self.record = Record::default();
        let Ok(text) = fs::read_to_string(self.record_path()) else {
            return;
        };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key {
                "enabled" => self.record.enabled = value == "1",
                "confirmed" => self.record.confirmed = value == "1",
                "exe" => self.record.exe_path = value.to_owned(),
                "mechanism" => {
                    self.record.mechanism = match value.parse() {
                        Ok(1) => Mechanism::LogonTask,
                        Ok(2) => Mechanism::RunKey,
                        Ok(3) => Mechanism::StartupFolder,
                        _ => Mechanism::None,
                    };
                }
                _ => {}
            }
        }
    }

    fn save(&mut self) {
        if fs::create_dir_all(&self.directory).is_err() {
            self.platform.log(
                "could not write the autostart record; the setting will not survive a restart",
            );
            return;
        }
        let text = format!(
            "enabled={}\nmechanism={}\nconfirmed={}\nexe={}\n",
            u8::from(self.record.enabled),
            self.record.mechanism as u8,
            u8::from(self.record.confirmed),
            self.record.exe_path
        );
        if fs::write(self.record_path(), text).is_err() {
            self.platform.log(
                "could not write the autostart record; the setting will not survive a restart",
            );
        }
    }
}
