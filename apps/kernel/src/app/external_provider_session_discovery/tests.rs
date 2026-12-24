use super::*;
use crate::history::SessionHistoryEntryKind;
use std::fs::OpenOptions;
use std::io::{self, Write};

mod claude;
mod codex;
mod common;
mod opencode;

pub(super) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub(super) fn temp_dir(name: &str) -> TempDir {
    let path = env::temp_dir().join(format!("chariox-{name}-{}", unix_epoch_ms()));
    match fs::create_dir_all(&path) {
        Ok(()) => TempDir { path },
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let fallback =
                env::temp_dir().join(format!("chariox-{name}-{}-fallback", unix_epoch_ms()));
            fs::create_dir_all(&fallback).unwrap();
            TempDir { path: fallback }
        }
        Err(error) => panic!("failed to create temp dir: {error}"),
    }
}

pub(super) fn seed_opencode_sqlite(path: &Path) {
    let connection = Connection::open(path).expect("sqlite fixture should open");
    connection
            .execute_batch(
                r#"
                create table session_v2 (
                    id text primary key,
                    project_id text not null,
                    slug text not null,
                    directory text not null,
                    title text,
                    version text not null,
                    time_created integer not null,
                    time_updated integer not null
                );
                create table session_message (
                    id text primary key,
                    session_id text not null,
                    type text not null,
                    seq integer not null,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null
                );
                create table session_part (
                    message_id text not null,
                    session_id text not null,
                    ordinal integer not null,
                    type text not null,
                    call_id text,
                    time_created integer not null,
                    time_updated integer not null,
                    data text not null,
                    primary key (message_id, ordinal)
                );
                insert into session_v2 values (
                    'ses_sqlite_1', 'project_1', 'sqlite-imports',
                    '/repo/sqlite', 'SQLite OpenCode import', '2.6.7',
                    1782113000000, 1782113050000
                );
                insert into session_message values (
                    'msg_switch', 'ses_sqlite_1', 'agent-switched', 1,
                    1782113000500, 1782113000500, '{"agent":"build"}'
                );
                insert into session_message values (
                    'msg_user', 'ses_sqlite_1', 'user', 5, 1782113001000, 1782113001000,
                    '{"text":"Investigate SQLite-backed OpenCode imports.","files":[],"agents":[]}'
                );
                insert into session_message values (
                    'msg_assistant', 'ses_sqlite_1', 'assistant', 6, 1782113002000, 1782113003000,
                    '{"model":{"id":"kimi-k2.6","providerID":"moonshot"},"content":[],"tokens":{"input":10,"output":5},"time":{"completed":1782113003000},"finish":"stop"}'
                );
                insert into session_message values (
                    'msg_idle', 'ses_sqlite_1', 'idle', 9, 1782113003001, 1782113003001,
                    '{"outcome":"succeeded"}'
                );
                insert into session_part values (
                    'msg_assistant', 'ses_sqlite_1', 0, 'reasoning', null,
                    1782113002001, 1782113002001,
                    '{"type":"reasoning","text":"Internal reasoning"}'
                );
                insert into session_part values (
                    'msg_assistant', 'ses_sqlite_1', 1, 'tool', 'call_1',
                    1782113002002, 1782113002002,
                    '{"type":"tool","id":"call_1","name":"shell","state":{"status":"completed","input":{"command":"printf TOOL_STEP_01"},"content":[{"type":"text","text":"created"}]}}'
                );
                insert into session_part values (
                    'msg_assistant', 'ses_sqlite_1', 2, 'text', null,
                    1782113003000, 1782113003000,
                    '{"type":"text","text":"Read the messages and their parts."}'
                );
                "#,
            )
            .expect("sqlite fixture should seed");
}
