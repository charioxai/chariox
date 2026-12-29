// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Peer 486. Only text and the result of a single unlock request travel between kernels.
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 486;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpokenEvent {
    pub spoken_op_id: String,
    pub destination: String,
    pub body: Body,
}

#[derive(Serialize, Deserialize)]
pub enum Body {
    Request(Operation),
    Reply { kind: Kind, result: Outcome },
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
pub enum Kind {
    Probe,
    Start,
    Read,
    Finish,
}

#[derive(Serialize, Deserialize)]
pub enum Operation {
    Probe,
    Start(Start),
    Read {
        root: String,
        after: u64,
        stop: bool,
    },
    Finish {
        root: String,
        question: Question,
        opened: bool,
    },
}

impl Operation {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Probe => Kind::Probe,
            Self::Start(_) => Kind::Start,
            Self::Read { .. } => Kind::Read,
            Self::Finish { .. } => Kind::Finish,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    pub request_id: String,
    pub room: String,
    pub agent: String,
    pub words: String,
    pub locked: bool,
    pub requires_phone_pin: bool,
}

#[derive(Serialize, Deserialize)]
pub enum Outcome {
    Ready,
    Started { root: String },
    Page(Page),
    Finished,
    Refused,
    Uncertain,
}

#[derive(Serialize, Deserialize)]
pub struct Page {
    pub pieces: Vec<(u64, String)>,
    pub question: Option<Question>,
    pub done: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub id: String,
    pub prompt: String,
}
