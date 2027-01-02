// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! The calls service with the phone's DSP call bridge, through `answer_call` / `hangup_call`. The sound card and
//! callaudiod are fixture executables in place of `amixer` and `busctl`: the card's controls live in a file the
//! fixture reads and writes the way amixer does, and every callaudiod method call is logged.

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use super::call_output::CallOutput;
use super::dsp_bridge::{
    CALLER_CAPTURE_PCM, CALL_PLAYBACK_PCM, MIC_MUX, PLAYBACK_MIXER, VOICE_EARPIECE, VOICE_SPEAKER,
};
use super::mixer::{parse_amixer_contents, MixerValues};
use super::*;
use crate::error::DaemonError;
use crate::test_temp_dir::TestTempDir;

const STANDIN_C: &str = r##"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

static int file_exists(const char *path) {
    struct stat st;
    return stat(path, &st) == 0;
}

static void join_path(char *out, size_t n, const char *dir, const char *name) {
    snprintf(out, n, "%s/%s", dir, name);
}

static void append_line(const char *path, const char *line) {
    FILE *f = fopen(path, "a");
    if (!f) return;
    fprintf(f, "%s\n", line);
    fclose(f);
}

static void write_line(const char *path, const char *line) {
    FILE *f = fopen(path, "w");
    if (!f) return;
    fprintf(f, "%s\n", line);
    fclose(f);
}

static int read_first_line(const char *path, char *buf, size_t n) {
    buf[0] = '\0';
    FILE *f = fopen(path, "r");
    if (!f) return 0;
    if (!fgets(buf, (int)n, f)) {
        fclose(f);
        return 0;
    }
    fclose(f);
    size_t len = strlen(buf);
    while (len > 0 && (buf[len - 1] == '\n' || buf[len - 1] == '\r')) {
        buf[--len] = '\0';
    }
    return 1;
}

static void strip_eol(char *s) {
    size_t len = strlen(s);
    while (len > 0 && (s[len - 1] == '\n' || s[len - 1] == '\r')) {
        s[--len] = '\0';
    }
}

static void join_args(char *out, size_t n, int argc, char **argv) {
    size_t pos = 0;
    out[0] = '\0';
    for (int i = 1; i < argc; i++) {
        if (i > 1 && pos + 1 < n) out[pos++] = ' ';
        size_t l = strlen(argv[i]);
        if (pos + l >= n) l = n - pos - 1;
        memcpy(out + pos, argv[i], l);
        pos += l;
        out[pos] = '\0';
    }
}

static int amixer_cset(const char *dir, const char *name, const char *want) {
    char p_log[4096], p_ign[4096], p_fail[4096], p_stuck[4096], p_ctrl[4096], p_tmp[4096];
    char entry[2048];
    join_path(p_log, sizeof(p_log), dir, "cset.log");
    snprintf(entry, sizeof(entry), "%s=%s", name, want);
    append_line(p_log, entry);

    join_path(p_ign, sizeof(p_ign), dir, "ignore-cut");
    if (strcmp(want, "ZERO") == 0 && file_exists(p_ign)) {
        snprintf(entry, sizeof(entry), "%s=cut ignored", name);
        append_line(p_log, entry);
        return 0;
    }

    join_path(p_fail, sizeof(p_fail), dir, "fail-cset");
    if (file_exists(p_fail)) {
        FILE *ff = fopen(p_fail, "r");
        if (ff) {
            char fline[2048];
            while (fgets(fline, sizeof(fline), ff)) {
                strip_eol(fline);
                if (strcmp(fline, entry) == 0) {
                    fclose(ff);
                    fprintf(stderr, "amixer: Input/output error\n");
                    return 1;
                }
            }
            fclose(ff);
        }
    }

    join_path(p_stuck, sizeof(p_stuck), dir, "voice-output-stuck");
    int voice_select = (strstr(name, " Voice Mixer ") != NULL) && !file_exists(p_stuck);

    join_path(p_ctrl, sizeof(p_ctrl), dir, "controls.tsv");
    snprintf(p_tmp, sizeof(p_tmp), "%s/controls.new.%ld", dir, (long)getpid());
    FILE *in = fopen(p_ctrl, "r");
    FILE *out = fopen(p_tmp, "w");
    if (!in || !out) {
        if (in) fclose(in);
        if (out) fclose(out);
        unlink(p_tmp);
        return 1;
    }

    int found = 0;
    char line[4096];
    while (fgets(line, sizeof(line), in)) {
        strip_eol(line);
        char *t1 = strchr(line, '\t');
        if (!t1) continue;
        *t1 = '\0';
        char *type = t1 + 1;
        char *t2 = strchr(type, '\t');
        if (!t2) continue;
        *t2 = '\0';
        char *value = t2 + 1;
        char *t3 = strchr(value, '\t');
        char *items = "";
        if (t3) {
            *t3 = '\0';
            items = t3 + 1;
        }
        const char *cname = line;
        char val_buf[256];
        const char *new_val = value;
        if (strcmp(cname, name) == 0) {
            found = 1;
            if (strcmp(type, "ENUMERATED") == 0) {
                int idx = -1, i = 0;
                const char *p = items;
                while (1) {
                    const char *c = strchr(p, ',');
                    size_t len = c ? (size_t)(c - p) : strlen(p);
                    if (strlen(want) == len && strncmp(p, want, len) == 0) {
                        idx = i;
                    }
                    if (!c) break;
                    p = c + 1;
                    i++;
                }
                if (idx < 0) {
                    fclose(in);
                    fclose(out);
                    unlink(p_tmp);
                    fprintf(stderr, "amixer: Invalid value '%s'\n", want);
                    return 1;
                }
                snprintf(val_buf, sizeof(val_buf), "%d", idx);
                new_val = val_buf;
            } else {
                if (strcmp(want, "on") == 0 || strcmp(want, "off") == 0) {
                    new_val = want;
                } else {
                    fclose(in);
                    fclose(out);
                    unlink(p_tmp);
                    fprintf(stderr, "amixer: Invalid value '%s'\n", want);
                    return 1;
                }
            }
        }
        if (voice_select && strstr(cname, " Voice Mixer ") != NULL) {
            new_val = (strcmp(cname, name) == 0) ? "on" : "off";
        }
        fprintf(out, "%s\t%s\t%s\t%s\n", cname, type, new_val, items);
    }
    fclose(in);
    fclose(out);
    if (!found) {
        unlink(p_tmp);
        fprintf(stderr, "amixer: Cannot find the given element from control hw:0\n");
        return 1;
    }
    if (rename(p_tmp, p_ctrl) != 0) {
        unlink(p_tmp);
        return 1;
    }
    return 0;
}

static int run_amixer(const char *dir, int argc, char **argv) {
    if (argc < 4 || strcmp(argv[1], "-c") != 0) return 64;
    int idx = 3;
    if (idx < argc && strcmp(argv[idx], "-q") == 0) idx++;
    if (idx >= argc) return 64;
    if (strcmp(argv[idx], "contents") == 0) {
        char p_ctrl[4096];
        join_path(p_ctrl, sizeof(p_ctrl), dir, "controls.tsv");
        FILE *f = fopen(p_ctrl, "r");
        if (!f) return 1;
        char line[4096];
        int n = 0;
        while (fgets(line, sizeof(line), f)) {
            strip_eol(line);
            char *t1 = strchr(line, '\t');
            if (!t1) continue;
            *t1 = '\0';
            char *type = t1 + 1;
            char *t2 = strchr(type, '\t');
            if (!t2) continue;
            *t2 = '\0';
            char *value = t2 + 1;
            char *t3 = strchr(value, '\t');
            char *items = "";
            if (t3) {
                *t3 = '\0';
                items = t3 + 1;
            }
            n++;
            printf("numid=%d,iface=MIXER,name='%s'\n", n, line);
            if (strcmp(type, "ENUMERATED") == 0) {
                int count = 1;
                for (const char *p = items; *p; p++) if (*p == ',') count++;
                printf("  ; type=ENUMERATED,access=rw------,values=1,items=%d\n", count);
                const char *p = items;
                int i = 0;
                while (1) {
                    const char *c = strchr(p, ',');
                    size_t len = c ? (size_t)(c - p) : strlen(p);
                    printf("  ; Item #%d '%.*s'\n", i, (int)len, p);
                    if (!c) break;
                    p = c + 1;
                    i++;
                }
            } else {
                printf("  ; type=BOOLEAN,access=rw------,values=1\n");
            }
            printf("  : values=%s\n", value);
        }
        fclose(f);
        return 0;
    }
    if (strcmp(argv[idx], "cset") == 0) {
        if (idx + 2 >= argc) return 64;
        const char *name = argv[idx + 1];
        if (strncmp(name, "name=", 5) == 0) name += 5;
        return amixer_cset(dir, name, argv[idx + 2]);
    }
    return 64;
}

static int run_busctl(const char *dir, int argc, char **argv) {
    char joined[4096], path[4096], path2[4096], reply[256];
    join_args(joined, sizeof(joined), argc, argv);
    join_path(path, sizeof(path), dir, "busctl.log");
    append_line(path, joined);

    join_path(path, sizeof(path), dir, "daemon-reselect");
    if (strstr(joined, "EnableSpeaker b true") && file_exists(path)) {
        join_path(path2, sizeof(path2), dir, "card.profile");
        write_line(path2, "Voice Call (Earpiece, Mic)");
    }

    join_path(path, sizeof(path), dir, "busctl.reply");
    read_first_line(path, reply, sizeof(reply));
    if (strcmp(reply, "b true") == 0) {
        if (strstr(joined, "MuteMic b true")) {
            join_path(path, sizeof(path), dir, "source.muted");
            write_line(path, "1");
            join_path(path, sizeof(path), dir, "persist-wireplumber-mute");
            if (file_exists(path)) {
                join_path(path2, sizeof(path2), dir, "hifi.source.muted");
                write_line(path2, "1");
            }
        } else if (strstr(joined, "MuteMic b false")) {
            join_path(path, sizeof(path), dir, "refuse-unmute-mic");
            if (file_exists(path)) {
                printf("b false\n");
                return 0;
            }
            join_path(path, sizeof(path), dir, "source.muted");
            write_line(path, "0");
        } else if (strstr(joined, "SelectMode u 1")) {
            join_path(path, sizeof(path), dir, "verb-opens-microphone");
            if (file_exists(path)) {
                amixer_cset(dir, "CDC_IF TX7 MUX", "DEC7");
            }
            join_path(path, sizeof(path), dir, "two-outputs");
            if (file_exists(path)) {
                join_path(path2, sizeof(path2), dir, "card.profile");
                write_line(path2, "Voice Call");
            }
        } else if (strstr(joined, "SelectMode u 0")) {
            join_path(path, sizeof(path), dir, "card.profile");
            write_line(path, "HiFi");
            join_path(path, sizeof(path), dir, "hifi.source.muted");
            if (file_exists(path)) {
                char muted[64];
                read_first_line(path, muted, sizeof(muted));
                join_path(path2, sizeof(path2), dir, "source.muted");
                write_line(path2, muted);
            }
        }
    }
    printf("%s\n", reply);
    return 0;
}

static int run_pactl(const char *dir, int argc, char **argv) {
    char joined[4096], path[4096], path2[4096], profile[512];
    join_args(joined, sizeof(joined), argc, argv);
    join_path(path, sizeof(path), dir, "pactl.log");
    append_line(path, joined);

    join_path(path, sizeof(path), dir, "service-hangs");
    while (file_exists(path)) usleep(50000);

    join_path(path, sizeof(path), dir, "card.profile");
    read_first_line(path, profile, sizeof(profile));

    const char *a1 = argc > 1 ? argv[1] : "";
    const char *a2 = argc > 2 ? argv[2] : "";
    if (strcmp(a1, "list") == 0 && strcmp(a2, "cards") == 0) {
        printf("Card #42\n");
        printf("\tName: alsa_card.platform-sound\n");
        printf("\tDriver: alsa\n");
        printf("\tProfiles:\n");
        printf("\t\tHiFi (Mic, Speaker): Play HiFi quality Music (sinks: 1, sources: 1, priority: 8400, available: yes)\n");
        printf("\t\tVoice Call (Earpiece, Mic): Make a phone call (sinks: 1, sources: 1, priority: 4400, available: yes)\n");
        join_path(path, sizeof(path), dir, "no-speaker-profile");
        if (!file_exists(path)) {
            printf("\t\tVoice Call (Mic, Speaker): Make a phone call (sinks: 1, sources: 1, priority: 4300, available: yes)\n");
        }
        printf("\t\toff: Off (sinks: 0, sources: 0, priority: 0, available: yes)\n");
        printf("\tActive Profile: %s\n", profile);
        return 0;
    }
    if (strcmp(a1, "list") == 0 && strcmp(a2, "sources") == 0) {
        join_path(path, sizeof(path), dir, "hifi-dual-mics");
        if (strcmp(profile, "HiFi") == 0 && file_exists(path)) {
            printf("53\talsa_input.platform-sound.HiFi__Mic1__source\tPipeWire\n");
            printf("73\talsa_input.platform-sound.HiFi__Mic2__source\tPipeWire\n");
        } else {
            printf("79\talsa_output.platform-sound.Voice_Call__Speaker__sink.monitor\tPipeWire\n");
            join_path(path, sizeof(path), dir, "wrong-card");
            join_path(path2, sizeof(path2), dir, "missing-source");
            if (file_exists(path) && strcmp(profile, "Voice Call (Mic, Speaker)") == 0) {
                printf("80\talsa_input.other.Voice_Call__Mic__source\tPipeWire\n");
            } else if (!file_exists(path2) || strcmp(profile, "Voice Call (Earpiece, Mic)") == 0) {
                printf("80\talsa_input.platform-sound.Voice_Call__Mic__source\tPipeWire\n");
            }
        }
        return 0;
    }
    if (strcmp(a1, "list") == 0 && strcmp(a2, "sinks") == 0) {
        join_path(path, sizeof(path), dir, "revert");
        if (file_exists(path) && strcmp(profile, "Voice Call (Mic, Speaker)") == 0) {
            join_path(path2, sizeof(path2), dir, "seen");
            if (file_exists(path2)) {
                join_path(path, sizeof(path), dir, "card.profile");
                write_line(path, "Voice Call (Earpiece, Mic)");
            }
            FILE *sf = fopen(path2, "w");
            if (sf) fclose(sf);
        }
        join_path(path, sizeof(path), dir, "hifi-only");
        join_path(path2, sizeof(path2), dir, "stuck-earpiece-sink");
        if (strcmp(profile, "Voice Call") == 0) {
            printf("71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n");
            printf("79\talsa_output.platform-sound.Voice_Call__Speaker__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n");
        } else if (file_exists(path) && strcmp(profile, "Voice Call (Mic, Speaker)") == 0) {
            printf("79\talsa_output.platform-sound.HiFi__Speaker__sink\tPipeWire\n");
        } else if (file_exists(path2)) {
            printf("71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n");
        } else if (strcmp(profile, "Voice Call (Mic, Speaker)") == 0) {
            printf("79\talsa_output.platform-sound.Voice_Call__Speaker__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n");
        } else {
            printf("71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n");
        }
        return 0;
    }
    if (strcmp(a1, "set-card-profile") == 0 && strcmp(a2, "alsa_card.platform-sound") == 0 && argc >= 4) {
        join_path(path, sizeof(path), dir, "ignore-profile-switch");
        if (file_exists(path)) return 0;
        join_path(path, sizeof(path), dir, "card.profile");
        write_line(path, argv[3]);
        join_path(path, sizeof(path), dir, "reset-mic");
        if (file_exists(path)) {
            amixer_cset(dir, "CDC_IF TX7 MUX", "DEC7");
        }
        return 0;
    }
    if (strcmp(a1, "set-default-sink") == 0 && argc >= 3) {
        if (strcmp(profile, "Voice Call") != 0) {
            fprintf(stderr, "Failure: No such entity\n");
            return 1;
        }
        join_path(path, sizeof(path), dir, "default.sink");
        write_line(path, a2);
        join_path(path, sizeof(path), dir, "choice");
        write_line(path, a2);
        return 0;
    }
    if (strcmp(a1, "get-default-sink") == 0 && argc == 2) {
        char ds[512];
        join_path(path, sizeof(path), dir, "default.sink");
        read_first_line(path, ds, sizeof(ds));
        printf("%s\n", ds);
        return 0;
    }
    if (strcmp(a1, "get-default-source") == 0 && argc == 2) {
        char ds[512];
        join_path(path, sizeof(path), dir, "default.source");
        if (read_first_line(path, ds, sizeof(ds))) {
            printf("%s\n", ds);
        } else {
            printf("alsa_input.platform-sound.HiFi__Mic1__source\n");
        }
        return 0;
    }
    if (strcmp(a1, "set-default-source") == 0 && argc >= 3) {
        join_path(path, sizeof(path), dir, "default.source");
        write_line(path, a2);
        return 0;
    }
    if (strcmp(a1, "get-source-mute") == 0 && strcmp(a2, "@DEFAULT_SOURCE@") == 0) {
        char muted[64];
        join_path(path, sizeof(path), dir, "source.muted");
        if (read_first_line(path, muted, sizeof(muted)) && strcmp(muted, "1") == 0) {
            printf("Mute: yes\n");
        } else {
            printf("Mute: no\n");
        }
        return 0;
    }
    if (strcmp(a1, "set-source-mute") == 0 && strcmp(a2, "@DEFAULT_SOURCE@") == 0 && argc >= 4) {
        const char *want = argv[3];
        join_path(path, sizeof(path), dir, "refuse-source-unmute");
        if (file_exists(path) && strcmp(want, "0") == 0) {
            fprintf(stderr, "Failure: Access denied\n");
            return 1;
        }
        join_path(path, sizeof(path), dir, "source.muted");
        write_line(path, want);
        join_path(path, sizeof(path), dir, "persist-wireplumber-mute");
        if (file_exists(path)) {
            join_path(path2, sizeof(path2), dir, "hifi.source.muted");
            write_line(path2, want);
        }
        return 0;
    }
    fprintf(stderr, "unexpected pactl args: %s\n", joined);
    return 64;
}

static int run_pw_metadata(const char *dir, int argc, char **argv) {
    char joined[4096], path[4096];
    const char *key = "default.configured.audio.sink";
    join_args(joined, sizeof(joined), argc, argv);
    join_path(path, sizeof(path), dir, "pw-metadata.log");
    append_line(path, joined);

    join_path(path, sizeof(path), dir, "service-hangs");
    while (file_exists(path)) usleep(50000);

    if (argc == 5 && strcmp(argv[1], "-n") == 0 && strcmp(argv[2], "default") == 0
        && strcmp(argv[3], "0") == 0 && strcmp(argv[4], key) == 0) {
        printf("Found \"default\" metadata 33\n");
        join_path(path, sizeof(path), dir, "choice");
        char ch[512];
        if (read_first_line(path, ch, sizeof(ch))) {
            printf("update: id:0 key:'%s' value:'{\"name\":\"%s\"}' type:'Spa:String:JSON'\n", key, ch);
        }
        return 0;
    }
    if (argc == 6 && strcmp(argv[1], "-n") == 0 && strcmp(argv[2], "default") == 0
        && strcmp(argv[3], "-d") == 0 && strcmp(argv[4], "0") == 0 && strcmp(argv[5], key) == 0) {
        join_path(path, sizeof(path), dir, "choice");
        unlink(path);
        return 0;
    }
    if (argc == 7 && strcmp(argv[1], "-n") == 0 && strcmp(argv[2], "default") == 0
        && strcmp(argv[3], "0") == 0 && strcmp(argv[4], key) == 0
        && strcmp(argv[6], "Spa:String:JSON") == 0) {
        const char *p = strstr(argv[5], "\"name\":");
        if (p) {
            p += 7;
            while (*p == ' ' || *p == '\t') p++;
            if (*p == '"') {
                p++;
                const char *end = strchr(p, '"');
                if (end) {
                    char val[512];
                    size_t len = (size_t)(end - p);
                    if (len >= sizeof(val)) len = sizeof(val) - 1;
                    memcpy(val, p, len);
                    val[len] = '\0';
                    join_path(path, sizeof(path), dir, "choice");
                    write_line(path, val);
                    return 0;
                }
            }
        }
    }
    fprintf(stderr, "unexpected pw-metadata args: %s\n", joined);
    return 64;
}

int main(int argc, char **argv) {
    const char *prog = argv[0];
    const char *slash = strrchr(prog, '/');
    char dir[4096];
    const char *base = prog;
    if (slash) {
        size_t dlen = (size_t)(slash - prog);
        if (dlen >= sizeof(dir)) dlen = sizeof(dir) - 1;
        memcpy(dir, prog, dlen);
        dir[dlen] = '\0';
        base = slash + 1;
    } else {
        strcpy(dir, ".");
    }
    if (strcmp(base, "amixer") == 0) return run_amixer(dir, argc, argv);
    if (strcmp(base, "busctl") == 0) return run_busctl(dir, argc, argv);
    if (strcmp(base, "pactl") == 0) return run_pactl(dir, argc, argv);
    if (strcmp(base, "pw-metadata") == 0) return run_pw_metadata(dir, argc, argv);
    fprintf(stderr, "unknown standin: %s\n", base);
    return 64;
}
"##;

fn compiled_standin_elf() -> Option<&'static [u8]> {
    static ELF: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    ELF.get_or_init(|| {
        let dir = TestTempDir::new("dsp-standin-cc");
        let src = dir.path().join("standin.c");
        let bin = dir.path().join("standin");
        std::fs::write(&src, STANDIN_C).ok()?;
        let status = std::process::Command::new("cc")
            .args(["-O2", "-o"])
            .arg(&bin)
            .arg(&src)
            .status()
            .ok()?;
        if !status.success() {
            return None;
        }
        std::fs::read(&bin).ok()
    })
    .as_deref()
}

const AMIXER: &str = r#"#!/bin/sh
# amixer stand-in: -c CARD contents | -c CARD -q cset name=NAME VALUE
set -u
case "$0" in */*) dir=${0%/*} ;; *) dir=. ;; esac
[ "${1:-}" = -c ] || exit 64
shift 2
[ "${1:-}" = -q ] && shift
case "${1:-}" in
contents)
	n=0
	while IFS='	' read -r name type value items; do
		n=$((n + 1))
		printf "numid=%d,iface=MIXER,name='%s'\n" "$n" "$name"
		if [ "$type" = ENUMERATED ]; then
			oldifs=$IFS
			set -f
			IFS=,
			set -- $items
			IFS=$oldifs
			set +f
			printf '  ; type=ENUMERATED,access=rw------,values=1,items=%d\n' "$#"
			i=0
			for it in "$@"; do
				printf "  ; Item #%d '%s'\n" "$i" "$it"
				i=$((i + 1))
			done
		else
			printf '  ; type=BOOLEAN,access=rw------,values=1\n'
		fi
		printf '  : values=%s\n' "$value"
	done < "$dir/controls.tsv"
	;;
cset)
	name=${2#name=}
	want=$3
	printf '%s=%s\n' "$name" "$want" >> "$dir/cset.log"
	if [ "$want" = ZERO ] && [ -f "$dir/ignore-cut" ]; then
		printf '%s=cut ignored\n' "$name" >> "$dir/cset.log"
		exit 0
	fi
	if [ -f "$dir/fail-cset" ]; then
		while IFS= read -r fline || [ -n "$fline" ]; do
			if [ "$fline" = "$name=$want" ]; then
				printf 'amixer: Input/output error\n' >&2
				exit 1
			fi
		done < "$dir/fail-cset"
	fi
	# The chip has one voice output: any write to one of its switches selects that one, "off" too.
	voice_select=0
	case "$name" in
	*" Voice Mixer "*) [ -f "$dir/voice-output-stuck" ] || voice_select=1 ;;
	esac
	found=0
	tmp="$dir/controls.new.$$"
	exec 3> "$tmp"
	while IFS='	' read -r cname type value items; do
		if [ "$cname" = "$name" ]; then
			found=1
			if [ "$type" = ENUMERATED ]; then
				oldifs=$IFS
				set -f
				IFS=,
				set -- $items
				IFS=$oldifs
				set +f
				idx=
				i=0
				for it in "$@"; do
					[ "$it" = "$want" ] && idx=$i
					i=$((i + 1))
				done
				if [ -z "$idx" ]; then
					exec 3>&-
					rm -f "$tmp"
					printf "amixer: Invalid value '%s'\n" "$want" >&2
					exit 1
				fi
				value=$idx
			else
				case "$want" in
				on | off) value=$want ;;
				*)
					exec 3>&-
					rm -f "$tmp"
					printf "amixer: Invalid value '%s'\n" "$want" >&2
					exit 1
					;;
				esac
			fi
		fi
		if [ "$voice_select" = 1 ]; then
			case "$cname" in
			*" Voice Mixer "*)
				if [ "$cname" = "$name" ]; then value=on; else value=off; fi
				;;
			esac
		fi
		printf '%s\t%s\t%s\t%s\n' "$cname" "$type" "$value" "$items" >&3
	done < "$dir/controls.tsv"
	exec 3>&-
	if [ "$found" != 1 ]; then
		rm -f "$tmp"
		printf 'amixer: Cannot find the given element from control hw:0\n' >&2
		exit 1
	fi
	mv "$tmp" "$dir/controls.tsv"
	;;
*) exit 64 ;;
esac
"#;

const BUSCTL: &str = r#"#!/bin/sh
# busctl stand-in for callaudiod: logs the call, answers with the reply file
case "$0" in */*) dir=${0%/*} ;; *) dir=. ;; esac
printf '%s\n' "$*" >> "$dir/busctl.log"
# Note: like real callaudiod on OnePlus 6, EnableSpeaker does NOT switch the sound card profile!
case "$*" in
*"EnableSpeaker b true"*)
	[ ! -f "$dir/daemon-reselect" ] || printf 'Voice Call (Earpiece, Mic)\n' > "$dir/card.profile"
	;;
esac
reply=
IFS= read -r reply < "$dir/busctl.reply" || true
if [ "$reply" = "b true" ]; then
	case "$*" in
	*"MuteMic b true"*)
		printf '1\n' > "$dir/source.muted"
		if [ -f "$dir/persist-wireplumber-mute" ]; then
			printf '1\n' > "$dir/hifi.source.muted"
		fi
		;;
	*"MuteMic b false"*)
		if [ -f "$dir/refuse-unmute-mic" ]; then
			printf 'b false\n'
			exit 0
		fi
		printf '0\n' > "$dir/source.muted"
		;;
	*"SelectMode u 1"*)
		# The "Voice Call" verb of the phone's sound profile puts the microphone on the line.
		if [ -f "$dir/verb-opens-microphone" ]; then
			"$dir/amixer" -c 0 -q cset "name=CDC_IF TX7 MUX" DEC7
		fi
		[ ! -f "$dir/two-outputs" ] || printf 'Voice Call\n' > "$dir/card.profile"
		;;
	*"SelectMode u 0"*)
		printf 'HiFi\n' > "$dir/card.profile"
		if [ -f "$dir/hifi.source.muted" ]; then
			muted=
			IFS= read -r muted < "$dir/hifi.source.muted" || true
			printf '%s\n' "$muted" > "$dir/source.muted"
		fi
		;;
	esac
fi
printf '%s\n' "$reply"
"#;

const PACTL: &str = r#"#!/bin/sh
# pactl stand-in for PipeWire/PulseAudio sound card profiles and sinks
set -u
case "$0" in */*) dir=${0%/*} ;; *) dir=. ;; esac
printf '%s\n' "$*" >> "$dir/pactl.log"
while [ -f "$dir/service-hangs" ]; do sleep 0.05; done
profile=
IFS= read -r profile < "$dir/card.profile" || true
case "${1:-} ${2:-}" in
"list cards")
	printf 'Card #42\n'
	printf '\tName: alsa_card.platform-sound\n'
	printf '\tDriver: alsa\n'
	printf '\tProfiles:\n'
	printf '\t\tHiFi (Mic, Speaker): Play HiFi quality Music (sinks: 1, sources: 1, priority: 8400, available: yes)\n'
	printf '\t\tVoice Call (Earpiece, Mic): Make a phone call (sinks: 1, sources: 1, priority: 4400, available: yes)\n'
	if [ ! -f "$dir/no-speaker-profile" ]; then
		printf '\t\tVoice Call (Mic, Speaker): Make a phone call (sinks: 1, sources: 1, priority: 4300, available: yes)\n'
	fi
	printf '\t\toff: Off (sinks: 0, sources: 0, priority: 0, available: yes)\n'
	printf '\tActive Profile: %s\n' "$profile"
	;;
"list sources")
	if [ "$profile" = "HiFi" ] && [ -f "$dir/hifi-dual-mics" ]; then
		printf '53\talsa_input.platform-sound.HiFi__Mic1__source\tPipeWire\n'
		printf '73\talsa_input.platform-sound.HiFi__Mic2__source\tPipeWire\n'
	else
		printf '79\talsa_output.platform-sound.Voice_Call__Speaker__sink.monitor\tPipeWire\n'
		if [ -f "$dir/wrong-card" ] && [ "$profile" = "Voice Call (Mic, Speaker)" ]; then
			printf '80\talsa_input.other.Voice_Call__Mic__source\tPipeWire\n'
		elif [ ! -f "$dir/missing-source" ] || [ "$profile" = "Voice Call (Earpiece, Mic)" ]; then
			printf '80\talsa_input.platform-sound.Voice_Call__Mic__source\tPipeWire\n'
		fi
	fi
	;;
"list sinks")
	if [ -f "$dir/revert" ] && [ "$profile" = "Voice Call (Mic, Speaker)" ]; then
		# Late reversal after the original two immediate reads both saw Speaker.
		if [ -f "$dir/seen" ]; then
			printf 'Voice Call (Earpiece, Mic)\n' > "$dir/card.profile"
		fi
		: > "$dir/seen"
	fi
	if [ "$profile" = "Voice Call" ]; then
		printf '71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n'
		printf '79\talsa_output.platform-sound.Voice_Call__Speaker__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n'
	elif [ -f "$dir/hifi-only" ] && [ "$profile" = "Voice Call (Mic, Speaker)" ]; then
		printf '79\talsa_output.platform-sound.HiFi__Speaker__sink\tPipeWire\n'
	elif [ -f "$dir/stuck-earpiece-sink" ]; then
		printf '71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n'
	elif [ "$profile" = "Voice Call (Mic, Speaker)" ]; then
		printf '79\talsa_output.platform-sound.Voice_Call__Speaker__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n'
	else
		printf '71\talsa_output.platform-sound.Voice_Call__Earpiece__sink\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED\n'
	fi
	;;
"set-card-profile alsa_card.platform-sound")
	want=$3
	if [ -f "$dir/ignore-profile-switch" ]; then
		exit 0
	fi
	printf '%s\n' "$want" > "$dir/card.profile"
	# A Voice Call UCM profile switch can re-apply SectionVerb and reopen the codec mic mux.
	if [ -f "$dir/reset-mic" ]; then
		"$dir/amixer" -c 0 -q cset "name=CDC_IF TX7 MUX" DEC7
	fi
	;;
"set-default-sink "*)
	[ "$profile" = "Voice Call" ] || { printf 'Failure: No such entity\n' >&2; exit 1; }
	printf '%s\n' "$2" > "$dir/default.sink"
	printf '%s\n' "$2" > "$dir/choice"
	;;
"get-default-sink ")
	ds=
	IFS= read -r ds < "$dir/default.sink" || true
	printf '%s\n' "$ds"
	;;
"get-default-source ")
	ds=
	if [ -f "$dir/default.source" ] && IFS= read -r ds < "$dir/default.source"; then
		printf '%s\n' "$ds"
	else
		printf 'alsa_input.platform-sound.HiFi__Mic1__source\n'
	fi
	;;
"set-default-source "*)
	printf '%s\n' "$2" > "$dir/default.source"
	;;
"get-source-mute @DEFAULT_SOURCE@")
	muted=0
	if [ -f "$dir/source.muted" ]; then
		IFS= read -r muted < "$dir/source.muted" || true
	fi
	if [ "$muted" = "1" ]; then
		printf 'Mute: yes\n'
	else
		printf 'Mute: no\n'
	fi
	;;
"set-source-mute @DEFAULT_SOURCE@")
	want=$3
	if [ -f "$dir/refuse-source-unmute" ] && [ "$want" = "0" ]; then
		printf 'Failure: Access denied\n' >&2
		exit 1
	fi
	printf '%s\n' "$want" > "$dir/source.muted"
	if [ -f "$dir/persist-wireplumber-mute" ]; then
		printf '%s\n' "$want" > "$dir/hifi.source.muted"
	fi
	;;
*)
	printf 'unexpected pactl args: %s\n' "$*" >&2
	exit 64
	;;
esac
"#;

const MIC_ITEMS: &str = "ZERO,RX_MIX_TX7,DEC7,DEC7_192";

/// The phone's card while it is idle with the call-audio modules: HiFi routes hold MultiMedia4 and MultiMedia5.
const PATCHED_CARD: &[(&str, &str)] = &[
    ("MultiMedia2 Mixer SLIMBUS_0_TX", "on"),
    ("MultiMedia4 Mixer SLIMBUS_1_TX", "on"),
    ("SLIMBUS_1_RX Audio Mixer MultiMedia5", "on"),
    ("MultiMedia6 Mixer SLIMBUS_2_TX", "off"),
    ("MultiMedia14 Mixer SLIMBUS_0_TX", "on"),
    ("MultiMedia6 Mixer VOICE_RECORD_RX", "off"),
    ("MultiMedia5 Mixer VOICE_RECORD_TX", "off"),
    ("VOICE_PLAYBACK_TX Audio Mixer MultiMedia4", "off"),
    ("VoiceMMode1 Incall Record Downlink Switch", "off"),
    ("VoiceMMode1 Incall Record Uplink Switch", "off"),
    ("VoiceMMode1 Incall Playback Switch", "off"),
];

struct Phone {
    dir: TestTempDir,
    socket: Option<std::path::PathBuf>,
}

impl Phone {
    fn new(name: &str, controls: &[(&str, &str)], callaudiod_reply: &str) -> Self {
        let dir = TestTempDir::new(name);
        let mut table = String::new();
        for (control, value) in controls {
            table.push_str(&format!("{control}\tBOOLEAN\t{value}\t\n"));
        }
        table.push_str(&format!("{MIC_MUX}\tENUMERATED\t2\t{MIC_ITEMS}\n"));
        std::fs::write(dir.path().join("controls.tsv"), table).unwrap();
        std::fs::write(dir.path().join("busctl.reply"), callaudiod_reply).unwrap();
        std::fs::write(
            dir.path().join("card.profile"),
            "Voice Call (Earpiece, Mic)\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("source.muted"), "0\n").unwrap();
        if let Some(elf) = compiled_standin_elf() {
            let standin = dir.path().join("standin");
            std::fs::write(&standin, elf).unwrap();
            std::fs::set_permissions(&standin, std::fs::Permissions::from_mode(0o700)).unwrap();
            for name in ["amixer", "busctl", "pactl"] {
                std::fs::hard_link(&standin, dir.path().join(name)).unwrap();
            }
        } else {
            for (name, body) in [("amixer", AMIXER), ("busctl", BUSCTL), ("pactl", PACTL)] {
                let path = dir.path().join(name);
                std::fs::write(&path, body).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        Self { dir, socket: None }
    }

    fn bin(&self, name: &str) -> String {
        self.dir.path().join(name).display().to_string()
    }

    fn card_profile(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("card.profile"))
            .unwrap()
            .trim()
            .to_string()
    }

    fn service(&self) -> (Arc<CallService>, Arc<MockModemBackend>) {
        let backend = Arc::new(MockModemBackend::new());
        let mut bridge =
            DspCallBridge::with_binaries(self.bin("amixer"), self.bin("busctl"), self.bin("pactl"));
        bridge.voice_socket = self.socket.clone();
        let bridge = Arc::new(bridge);
        let state = self.dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        (
            CallService::with_parts(state, backend.clone(), bridge),
            backend,
        )
    }

    fn mixer(&self) -> MixerValues {
        let output = std::process::Command::new(self.bin("amixer"))
            .args(["-c", "0", "contents"])
            .output()
            .unwrap();
        parse_amixer_contents(&String::from_utf8_lossy(&output.stdout))
    }

    fn log(&self, name: &str) -> Vec<String> {
        read_lines(&self.dir.path().join(name))
    }

    fn source_muted(&self) -> bool {
        std::fs::read_to_string(self.dir.path().join("source.muted"))
            .unwrap()
            .trim()
            == "1"
    }

    fn set_source_muted(&self, muted: bool) {
        std::fs::write(
            self.dir.path().join("source.muted"),
            if muted { "1\n" } else { "0\n" },
        )
        .unwrap();
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .map(|text| text.lines().map(str::to_string).collect())
        .unwrap_or_default()
}

fn select_mode(mode: u8) -> String {
    format!(
        "--user --timeout=10 call org.mobian_project.CallAudio /org/mobian_project/CallAudio \
         org.mobian_project.CallAudio SelectMode u {mode}"
    )
}

fn error_code(error: &DaemonError) -> &str {
    match error {
        DaemonError::RelayTransport { code, .. } => code,
        other => panic!("unexpected error {other:?}"),
    }
}

#[tokio::test]
async fn answered_call_owns_the_dsp_routes_and_callaudiod_mode_and_hangup_gives_them_back() {
    let phone = Phone::new("calls-dsp-bridge-owns", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let (_, handle) = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect("answer");
    let handle = handle.expect("call audio");

    assert_eq!(handle.capture_source, CALLER_CAPTURE_PCM);
    assert_eq!(handle.playback_target, CALL_PLAYBACK_PCM);
    assert_eq!(handle.call_audio_mode, CallAudioModeState::Call);
    let during = phone.mixer();
    for control in [
        "MultiMedia6 Mixer VOICE_RECORD_RX",
        "MultiMedia5 Mixer VOICE_RECORD_TX",
        "VOICE_PLAYBACK_TX Audio Mixer MultiMedia4",
        "VoiceMMode1 Incall Record Downlink Switch",
        "VoiceMMode1 Incall Record Uplink Switch",
        "VoiceMMode1 Incall Playback Switch",
    ] {
        assert_eq!(during[control], "on", "{control} during the call");
    }
    assert_eq!(during[MIC_MUX], "ZERO", "microphone cut at the codec");
    // q6routing keeps one back end per front end: the HiFi routes of MultiMedia4/5 are disconnected first.
    assert_eq!(during["MultiMedia4 Mixer SLIMBUS_1_TX"], "off");
    assert_eq!(during["SLIMBUS_1_RX Audio Mixer MultiMedia5"], "off");
    let cset = phone.log("cset.log");
    let position = |entry: &str| cset.iter().position(|line| line == entry).unwrap();
    assert!(
        position("MultiMedia4 Mixer SLIMBUS_1_TX=off")
            < position("VOICE_PLAYBACK_TX Audio Mixer MultiMedia4=on")
    );
    // Routes of other front ends stay as they were.
    assert_eq!(during["MultiMedia2 Mixer SLIMBUS_0_TX"], "on");
    assert_eq!(during["MultiMedia14 Mixer SLIMBUS_0_TX"], "on");
    assert_eq!(phone.log("busctl.log"), vec![select_mode(1)]);

    service.hangup_call("0", &call.id).await.expect("hang up");

    assert_eq!(
        phone.mixer(),
        before,
        "the mixer after the call is the mixer before it"
    );
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)]
    );
    assert!(service.active_calls().is_empty());
}

#[tokio::test]
async fn stock_sound_modules_refuse_the_call_audio_and_change_nothing() {
    let stock: Vec<(&str, &str)> = PATCHED_CARD
        .iter()
        .copied()
        .filter(|(control, _)| !control.contains("VOICE_") && !control.contains("Incall"))
        .collect();
    let phone = Phone::new("calls-dsp-bridge-stock", &stock, "b true\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let error = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("no in-call path");

    assert_eq!(error_code(&error), "calls_audio_path_missing");
    assert!(error.to_string().contains("call-audio modules"), "{error}");
    assert_eq!(phone.mixer(), before);
    assert!(phone.log("cset.log").is_empty());
    assert!(phone.log("busctl.log").is_empty(), "callaudiod untouched");
    assert_eq!(
        backend.get_call("0", &call.id).unwrap().state,
        ModemCallState::RingingIn,
        "a call without audio is not answered; the person still can"
    );
}

#[tokio::test]
async fn callaudiod_refusing_call_mode_leaves_the_call_on_with_the_refusal_visible() {
    let phone = Phone::new("calls-dsp-bridge-refused", PATCHED_CARD, "b false\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let (answered, handle) = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect("the agent's audio does not depend on callaudiod");
    let handle = handle.expect("call audio");

    assert_eq!(answered.state, ModemCallState::Active);
    let CallAudioModeState::AudioModeRefused { reason } = &handle.call_audio_mode else {
        panic!("refusal not recorded: {:?}", handle.call_audio_mode);
    };
    assert!(reason.contains("speaker and an earpiece port"), "{reason}");
    let shown = service.active_calls();
    assert_eq!(
        shown[0]
            .bridge
            .as_ref()
            .map(|bridge| &bridge.call_audio_mode),
        Some(&handle.call_audio_mode),
        "the refusal is part of the call's state"
    );
    assert_eq!(
        serde_json::to_value(&handle.call_audio_mode).unwrap()["state"],
        "audio_mode_refused"
    );
    let during = phone.mixer();
    assert_eq!(during["VOICE_PLAYBACK_TX Audio Mixer MultiMedia4"], "on");
    assert_eq!(during[MIC_MUX], "ZERO");

    service
        .hangup_call("0", &call.id)
        .await
        .expect("hang-up does not fail on callaudiod either");

    assert_eq!(phone.mixer(), before);
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)]
    );
}

#[tokio::test]
async fn a_second_call_does_not_take_the_audio_of_the_first() {
    let phone = Phone::new("calls-dsp-bridge-second", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    let first = backend.simulate_incoming_call("0", "+14155550101").unwrap();
    service
        .answer_call("0", &first.id, CallAudioUse::KernelVoice)
        .await
        .expect("first");
    let during = phone.mixer();
    let second = backend.simulate_incoming_call("0", "+14155550102").unwrap();

    let error = service
        .answer_call("0", &second.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("audio in use");

    assert_eq!(error_code(&error), "calls_bridge_already_active");
    assert_eq!(phone.mixer(), during, "the first call keeps its routes");
    service.hangup_call("0", &first.id).await.expect("hang up");
}

fn person() -> crate::local::CallActor {
    crate::local::CallActor::Person {
        client: "phone".into(),
    }
}

async fn answer_person(service: &CallService, backend: &MockModemBackend) -> String {
    service.watch_modem().await;
    backend.simulate_incoming_call("0", "+14155550101").unwrap();
    let ringing = service.reconcile(600).await.unwrap().remove(0);
    service.answer(&ringing.call_id, person()).await.unwrap();
    ringing.call_id
}

#[tokio::test]
async fn phone_mute_after_answer_cuts_the_codec_and_survives_speaker_switches() {
    let phone = Phone::new("calls-dsp-mute", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("reset-mic"), "").unwrap();
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let id = answer_person(&service, &backend).await;
    // The person's answer returns before the DSP bridge starts. Do not wait for audio_settled.
    let muted = service.set_audio_route(&id, true, false).await.unwrap();
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "mute must cut the modem uplink"
    );
    assert!(muted.audio.muted && !muted.audio.speaker);
    assert!(!phone
        .log("busctl.log")
        .iter()
        .any(|entry| entry.contains("EnableSpeaker")));
    for speaker in [true, false] {
        let changed = service.set_audio_route(&id, true, speaker).await.unwrap();
        assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
        assert!(changed.audio.muted);
        assert_eq!(changed.audio.speaker, speaker);
        let expected_profile = if speaker {
            "Voice Call (Mic, Speaker)"
        } else {
            "Voice Call (Earpiece, Mic)"
        };
        assert_eq!(phone.card_profile(), expected_profile);
        assert!(phone
            .log("busctl.log")
            .last()
            .unwrap()
            .ends_with(&format!("EnableSpeaker b {speaker}")));
    }
    let live = service.set_audio_route(&id, false, false).await.unwrap();
    assert!(!live.audio.muted);
    assert_eq!(phone.mixer()[MIC_MUX], before[MIC_MUX]);
    assert!(phone
        .log("busctl.log")
        .last()
        .unwrap()
        .ends_with("MuteMic b false"));
    service.set_audio_route(&id, true, true).await.unwrap();
    let ended = service.hangup(&id, person()).await.unwrap();
    assert!(ended.audio.muted && ended.audio.speaker);
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn phone_mute_does_not_depend_on_callaudiod_or_a_speaker_port() {
    let phone = Phone::new("calls-dsp-no-daemon", PATCHED_CARD, "b false\n");
    std::fs::write(phone.dir.path().join("no-speaker-profile"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let muted = service.set_audio_route(&id, true, false).await.unwrap();
    assert!(muted.audio.muted);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    let error = service.set_audio_route(&id, true, true).await.unwrap_err();
    assert_eq!(error_code(&error), "call_audio_route_refused");
    assert_eq!(service.open_call(&id).unwrap().audio, muted.audio);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    service.set_audio_route(&id, false, false).await.unwrap();
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn speaker_switch_moves_card_profile_and_sink_even_when_callaudiod_refuses_enable_speaker() {
    let phone = Phone::new("calls-dsp-speaker-direct", PATCHED_CARD, "b false\n");
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");

    let on = service.set_audio_route(&id, false, true).await.unwrap();
    assert!(on.audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Mic, Speaker)");
    assert!(phone
        .log("pactl.log")
        .iter()
        .any(|line| line == "set-card-profile alsa_card.platform-sound Voice Call (Mic, Speaker)"));

    let off = service.set_audio_route(&id, false, false).await.unwrap();
    assert!(!off.audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");
    assert!(
        phone
            .log("pactl.log")
            .iter()
            .any(|line| line
                == "set-card-profile alsa_card.platform-sound Voice Call (Earpiece, Mic)")
    );

    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn speaker_switch_refuses_when_card_profile_or_sink_stays_on_earpiece() {
    let phone = Phone::new("calls-dsp-speaker-stuck", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("ignore-profile-switch"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;

    let error = service.set_audio_route(&id, false, true).await.unwrap_err();
    assert_eq!(error_code(&error), "call_audio_route_refused");
    assert!(
        !service.open_call(&id).unwrap().audio.speaker,
        "speaker must stay false when the sound card did not switch profiles"
    );
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");

    // Even if the profile label updates, a sink stuck on Earpiece must still fail verification.
    std::fs::remove_file(phone.dir.path().join("ignore-profile-switch")).unwrap();
    std::fs::write(phone.dir.path().join("stuck-earpiece-sink"), "").unwrap();
    let sink_error = service.set_audio_route(&id, false, true).await.unwrap_err();
    assert_eq!(error_code(&sink_error), "call_audio_route_refused");
    assert!(!service.open_call(&id).unwrap().audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");

    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn phone_mute_requires_codec_readback_and_rolls_back_a_failed_change() {
    let phone = Phone::new("calls-dsp-mute-readback", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    std::fs::write(phone.dir.path().join("ignore-cut"), "").unwrap();
    let id = answer_person(&service, &backend).await;
    let error = service.set_audio_route(&id, true, true).await.unwrap_err();
    assert_eq!(error_code(&error), "call_audio_route_refused");
    let route = service.open_call(&id).unwrap().audio;
    assert!(!route.muted && !route.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    let log = phone.log("busctl.log");
    assert!(log
        .iter()
        .any(|line| line.ends_with("EnableSpeaker b false")));
    assert!(log.iter().any(|line| line.ends_with("MuteMic b false")));
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn a_person_answers_with_the_phone_microphone_and_sets_mute_and_speaker_through_callaudiod() {
    let phone = Phone::new("calls-dsp-bridge-person", PATCHED_CARD, "b true\n");
    let (service, backend) = phone.service();
    let before = phone.mixer();
    let call = backend.simulate_incoming_call("0", "+14155550101").unwrap();

    let (_, handle) = service
        .answer_call("0", &call.id, CallAudioUse::Person)
        .await
        .expect("answer");
    assert!(
        handle.is_none(),
        "the person's call audio starts after the answer"
    );
    service.audio_settled().await;

    let started = service.active_calls().remove(0).bridge;
    assert_eq!(started.expect("call audio").audio_use, CallAudioUse::Person);
    let during = phone.mixer();
    assert_eq!(
        during[MIC_MUX], before[MIC_MUX],
        "the person's microphone stays live"
    );
    assert_eq!(during["VoiceMMode1 Incall Playback Switch"], "on");
    service
        .bridge
        .set_audio_route(&call.id, true, true)
        .expect("mute and speaker");
    assert_eq!(phone.card_profile(), "Voice Call (Mic, Speaker)");
    let route = |method: &str, value: &str| {
        format!(
            "--user --timeout=10 call org.mobian_project.CallAudio /org/mobian_project/CallAudio \
             org.mobian_project.CallAudio {method} b {value}"
        )
    };
    assert_eq!(
        phone.log("busctl.log"),
        vec![
            select_mode(1),
            route("MuteMic", "true"),
            route("EnableSpeaker", "true")
        ]
    );
    let other = service
        .bridge
        .set_audio_route("99", false, false)
        .expect_err("not this phone's call");
    assert_eq!(error_code(&other), "calls_bridge_inactive");

    service.hangup_call("0", &call.id).await.expect("hang up");
    assert_eq!(phone.mixer(), before);
}

#[test]
fn amixer_contents_parse_switches_enumerations_and_multi_value_controls() {
    let text = "numid=1258,iface=MIXER,name='CDC_IF TX7 MUX'\n  ; type=ENUMERATED,access=rw------,values=1,items=4\n  ; Item #0 'ZERO'\n  ; Item #1 'RX_MIX_TX7'\n  ; Item #2 'DEC7'\n  ; Item #3 'DEC7_192'\n  : values=2\nnumid=1028,iface=MIXER,name='MultiMedia6 Mixer VOICE_RECORD_RX'\n  ; type=BOOLEAN,access=rw------,values=1\n  : values=off\nnumid=21,iface=MIXER,name='RX0 Digital Volume'\n  ; type=INTEGER,access=rw---R--,values=2,min=0,max=124,step=0\n  : values=101,99\n  | dBscale-min=-84.00dB,step=1.00dB,mute=1\n";

    let values = parse_amixer_contents(text);

    assert_eq!(values["CDC_IF TX7 MUX"], "DEC7");
    assert_eq!(values["MultiMedia6 Mixer VOICE_RECORD_RX"], "off");
    assert_eq!(values["RX0 Digital Volume"], "101,99");
    assert_eq!(values.len(), 3);
}

#[tokio::test]
async fn speaker_switch_writes_the_profile_after_the_daemon_reselects_earpiece() {
    let phone = Phone::new("calls-dsp-speaker-reselect", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("daemon-reselect"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let on = service.set_audio_route(&id, false, true).await.unwrap();
    assert!(on.audio.speaker);
    assert_eq!(phone.card_profile(), "Voice Call (Mic, Speaker)");
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn speaker_switch_requires_a_real_capture_source_and_stable_profile() {
    for fault in ["revert", "missing-source", "wrong-card", "hifi-only"] {
        let phone = Phone::new("calls-dsp-speaker-input", PATCHED_CARD, "b true\n");
        std::fs::write(phone.dir.path().join(fault), "").unwrap();
        let (service, backend) = phone.service();
        let id = answer_person(&service, &backend).await;
        let err = service.set_audio_route(&id, false, true).await.unwrap_err();
        assert_eq!(error_code(&err), "call_audio_route_refused");
        assert!(!service.open_call(&id).unwrap().audio.speaker);
        assert_eq!(phone.card_profile(), "Voice Call (Earpiece, Mic)");
        service.hangup(&id, person()).await.unwrap();
    }
}

/// A voice stream owner on a short socket path: it answers each reopen with the next reply
/// (`None` = accept and never answer) and records the card profile it saw.
struct VoiceOwner {
    _directory: std::fs::File,
    path: std::path::PathBuf,
}

impl VoiceOwner {
    fn bind(phone: &Phone) -> (Self, std::os::unix::net::UnixListener) {
        // A deeply nested test root can exceed the Unix socket path limit.
        let directory = std::fs::File::open(phone.dir.path()).unwrap();
        let path = std::path::PathBuf::from(format!(
            "/proc/self/fd/{}/reopen",
            std::os::fd::AsRawFd::as_raw_fd(&directory)
        ));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        (
            Self {
                _directory: directory,
                path,
            },
            listener,
        )
    }

    fn serve(
        listener: std::os::unix::net::UnixListener,
        profile: std::path::PathBuf,
        replies: Vec<Option<&'static [u8]>>,
    ) -> std::thread::JoinHandle<Vec<String>> {
        Self::serve_notifying(listener, profile, replies, None)
    }

    fn serve_notifying(
        listener: std::os::unix::net::UnixListener,
        profile: std::path::PathBuf,
        replies: Vec<Option<&'static [u8]>>,
        mut first_seen: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> std::thread::JoinHandle<Vec<String>> {
        use std::io::{BufRead, Write};
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut held = Vec::new();
            for reply in replies {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let client = loop {
                    match listener.accept() {
                        Ok((client, _)) => break client,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(std::time::Instant::now() < deadline, "missing voice reopen");
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(error) => panic!("voice socket: {error}"),
                    }
                };
                client.set_nonblocking(false).unwrap();
                let mut request = String::new();
                std::io::BufReader::new(&client)
                    .read_line(&mut request)
                    .unwrap();
                assert!(request.starts_with("reopen "), "request: {request:?}");
                seen.push(std::fs::read_to_string(&profile).unwrap().trim().to_owned());
                if let Some(signal) = first_seen.take() {
                    let _ = signal.send(());
                }
                std::fs::write(profile.with_file_name("reopens"), seen.len().to_string()).unwrap();
                match reply {
                    Some(reply) => (&client).write_all(reply).unwrap(),
                    None => held.push(client),
                }
            }
            seen
        })
    }
}

const SPEAKER_PROFILE: &str = "Voice Call (Mic, Speaker)";
const EAR_PROFILE: &str = "Voice Call (Earpiece, Mic)";

#[tokio::test]
async fn speaker_switch_reopens_after_routing_and_recovers_on_earpiece() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    // Fail once in each direction. A failed move to the loudspeaker reacquires the earpiece; a
    // failed return to the earpiece retries on the earpiece and never turns the loudspeaker on.
    let replies: Vec<Option<&[u8]>> =
        vec![Some(b"0"), Some(b"1"), Some(b"1"), Some(b"0"), Some(b"1")];
    let served = VoiceOwner::serve(listener, profile, replies);
    let _ = service.set_audio_route(&id, true, false).await.unwrap();
    let error = service.set_audio_route(&id, true, true).await.unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_stream_failed");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.speaker && audio.muted);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert!(
        service
            .set_audio_route(&id, true, true)
            .await
            .unwrap()
            .audio
            .speaker
    );
    let error = service.set_audio_route(&id, true, false).await.unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_stream_failed");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.speaker && audio.muted);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert_eq!(
        served.join().unwrap(),
        [
            SPEAKER_PROFILE,
            EAR_PROFILE,
            SPEAKER_PROFILE,
            EAR_PROFILE,
            EAR_PROFILE
        ]
    );
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn unmuting_to_the_earpiece_keeps_the_microphone_cut_until_the_path_is_confirmed() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    // Muted on the loudspeaker, then unmuted to the earpiece while both reopens fail.
    let replies: Vec<Option<&[u8]>> = vec![Some(b"1"), Some(b"0"), Some(b"0")];
    let served = VoiceOwner::serve(listener, profile, replies);
    assert!(
        service
            .set_audio_route(&id, true, true)
            .await
            .unwrap()
            .audio
            .speaker
    );
    let error = service
        .set_audio_route(&id, false, false)
        .await
        .unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_not_restored");
    // Nothing reaches the far end: the codec stays cut and every client sees it muted on the
    // earpiece the card really holds.
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    let audio = service.open_call(&id).unwrap().audio;
    assert!(audio.muted && !audio.speaker);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(
        served.join().unwrap(),
        [SPEAKER_PROFILE, EAR_PROFILE, EAR_PROFILE]
    );
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn a_lost_reopen_reply_is_a_refusal_and_the_microphone_stays_cut() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    // The owner takes the request to the loudspeaker but never answers; the return works.
    let replies: Vec<Option<&[u8]>> = vec![None, Some(b"1")];
    let served = VoiceOwner::serve(listener, profile, replies);
    let started = std::time::Instant::now();
    let error = service.set_audio_route(&id, false, true).await.unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_stream_failed");
    assert!(started.elapsed() < std::time::Duration::from_secs(8));
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.speaker && !audio.muted);
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(served.join().unwrap(), [SPEAKER_PROFILE, EAR_PROFILE]);
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn hangup_goes_through_while_a_route_change_waits_on_the_voice_stream() {
    let mut phone = Phone::new("q6", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    let replies: Vec<Option<&[u8]>> = vec![None, None];
    let (first_reopen_tx, first_reopen_rx) = tokio::sync::oneshot::channel();
    let served = VoiceOwner::serve_notifying(listener, profile, replies, Some(first_reopen_tx));
    let routing = {
        let service = Arc::clone(&service);
        let id = id.clone();
        tokio::spawn(async move { service.set_audio_route(&id, false, true).await })
    };
    first_reopen_rx
        .await
        .expect("route change reached the voice owner");
    let ended = service.hangup(&id, person()).await.unwrap();
    assert!(matches!(ended.state, crate::local::CallState::Ended { .. }));
    assert!(routing.await.unwrap().is_err());
    served.join().unwrap();
}

#[test]
fn a_full_voice_stream_queue_fails_at_once() {
    let dir = TestTempDir::new("calls-voice-queue");
    let directory = std::fs::File::open(dir.path()).unwrap();
    let path = std::path::PathBuf::from(format!(
        "/proc/self/fd/{}/reopen",
        std::os::fd::AsRawFd::as_raw_fd(&directory)
    ));
    let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
    // Shrink the queue to one pending connection and fill it; nobody accepts.
    assert_eq!(
        unsafe { libc::listen(std::os::fd::AsRawFd::as_raw_fd(&listener), 0) },
        0
    );
    let mut pending = Vec::new();
    let started = std::time::Instant::now();
    let refused = loop {
        match super::voice_stream::reopen(&path, std::time::Duration::from_millis(200)) {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break true,
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                pending.push(error);
                assert!(pending.len() < 4, "the queue never filled");
            }
            other => panic!("unexpected reopen outcome: {other:?}"),
        }
        if started.elapsed() > std::time::Duration::from_secs(20) {
            break false;
        }
    };
    assert!(refused);
    drop(listener);
}

#[test]
fn row_1406_agent_call_speaker_switches_output_while_keeping_handset_mic_cut_and_respects_mute_on_takeover(
) {
    let mut phone = Phone::new("q6-agent-route", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("reset-mic"), "").unwrap();
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let profile = phone.dir.path().join("card.profile");
    let served = VoiceOwner::serve(listener, profile, vec![Some(b"1"), Some(b"1")]);

    let before = phone.mixer();
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();

    bridge
        .start_bridge("7", CallAudioUse::KernelVoice)
        .expect("start kernel-voice bridge");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Switching speaker ON during an agent call switches the profile and reopens VoiceMMode1
    // while keeping the handset mic cut at ZERO even though UCM tries to reopen it.
    bridge
        .set_audio_route("7", false, true)
        .expect("enable speaker on agent call");
    assert_eq!(phone.card_profile(), SPEAKER_PROFILE);
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "enabling speaker on an agent call must never open the handset mic"
    );
    assert_eq!(
        bridge.audio_route("7"),
        Some(crate::local::CallAudioRoute {
            muted: false,
            speaker: true,
        })
    );

    // Muting and returning to earpiece keeps the handset mic cut and records muted=true.
    bridge
        .set_audio_route("7", true, false)
        .expect("mute and return to earpiece on agent call");
    assert_eq!(phone.card_profile(), EAR_PROFILE);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert_eq!(
        bridge.audio_route("7"),
        Some(crate::local::CallAudioRoute {
            muted: true,
            speaker: false,
        })
    );

    // Taking over while muted keeps the handset mic cut until the person explicitly unmutes.
    bridge
        .hand_to_person("7")
        .expect("hand muted agent call to person");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "takeover while muted must not hot-mic the handset"
    );

    bridge
        .set_audio_route("7", false, false)
        .expect("person unmutes after takeover");
    assert_eq!(phone.mixer()[MIC_MUX], before[MIC_MUX]);

    bridge.stop_bridge("7").expect("stop bridge");
    assert_eq!(served.join().unwrap(), [SPEAKER_PROFILE, EAR_PROFILE]);
    assert_eq!(phone.mixer(), before);
}

#[test]
fn row_1406_p2_reconciles_daemon_muted_and_handset_mic_across_kernel_voice_handback() {
    let phone = Phone::new("q6-handback-mute", PATCHED_CARD, "b true\n");
    let before = phone.mixer();
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = None;

    // 1. Mute on phone (daemon_muted=true) -> move to KernelVoice -> unmute -> hand back to phone:
    // hand_to_person must unmute callaudiod and reopen MIC_MUX.
    bridge
        .start_bridge("8", CallAudioUse::Person)
        .expect("start person bridge");
    bridge
        .set_audio_route("8", true, false)
        .expect("mute on phone");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert!(phone
        .log("busctl.log")
        .last()
        .unwrap()
        .ends_with("MuteMic b true"));

    bridge
        .hand_to_kernel_voice("8")
        .expect("move to kernel voice");
    bridge
        .set_audio_route("8", false, false)
        .expect("unmute remotely without speaker switch");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "handset mic stays cut while in KernelVoice"
    );

    bridge
        .hand_to_person("8")
        .expect("hand unmuted call back to phone");
    assert!(
        phone
            .log("busctl.log")
            .last()
            .unwrap()
            .ends_with("MuteMic b false"),
        "hand_to_person must reconcile callaudiod daemon_muted back to false"
    );
    assert_eq!(phone.mixer()[MIC_MUX], before[MIC_MUX]);

    // 2. Unmuted on phone -> move to KernelVoice -> mute remotely -> hand back to phone:
    // hand_to_person must keep MIC_MUX cut (no hot-mic) and sync callaudiod mute.
    bridge
        .hand_to_kernel_voice("8")
        .expect("move back to kernel voice");
    bridge
        .set_audio_route("8", true, false)
        .expect("mute remotely without speaker switch");
    bridge
        .hand_to_person("8")
        .expect("hand muted call back to phone");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "hand_to_person must not hot-mic a remotely muted call"
    );
    assert!(phone
        .log("busctl.log")
        .last()
        .unwrap()
        .ends_with("MuteMic b true"));

    bridge.stop_bridge("8").expect("stop bridge");
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn call_mute_and_hangup_restores_unmuted_pipewire_default_source() {
    let phone = Phone::new("calls-dsp-mute-restore-unmuted", PATCHED_CARD, "b true\n");
    // Simulate WirePlumber persisting Mic2 "mute": true onto the HiFi route when callaudiod mutes
    // during a call and restoring it when SelectMode(0) switches back to HiFi.
    std::fs::write(phone.dir.path().join("persist-wireplumber-mute"), "").unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    assert!(!phone.source_muted());

    service.set_audio_route(&id, true, false).await.unwrap();
    assert!(phone.source_muted(), "callaudiod MuteMic muted Mic2");

    service.hangup(&id, person()).await.unwrap();
    assert!(
        !phone.source_muted(),
        "hangup must restore the pre-call unmuted PipeWire default source after SelectMode(0)"
    );
    assert!(
        phone
            .log("pactl.log")
            .iter()
            .any(|line| line == "set-source-mute @DEFAULT_SOURCE@ 0"),
        "expected pactl unmute restore after hangup: {:?}",
        phone.log("pactl.log")
    );
}

#[tokio::test]
async fn call_hangup_preserves_pre_call_muted_source_when_muted_before_call() {
    let phone = Phone::new("calls-dsp-mute-restore-muted", PATCHED_CARD, "b true\n");
    phone.set_source_muted(true);
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;

    service.set_audio_route(&id, true, false).await.unwrap();
    service.hangup(&id, person()).await.unwrap();

    assert!(
        phone.source_muted(),
        "hangup must restore the pre-call muted state it found"
    );
}

#[tokio::test]
async fn call_unmute_opens_persisted_pipewire_mute_and_refuses_clearly_if_still_muted() {
    let phone = Phone::new("calls-dsp-unmute-pipewire", PATCHED_CARD, "b true\n");
    phone.set_source_muted(true);
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;

    // Unmuting an active call when PipeWire was muted beforehand must unmute the PipeWire source.
    service.set_audio_route(&id, false, false).await.unwrap();
    assert!(
        !phone.source_muted(),
        "unmuting a call must also clear persisted PipeWire source mute"
    );

    // If PipeWire refuses to unmute, surface a clear Microphone is muted error instead of silent uplink.
    phone.set_source_muted(true);
    std::fs::write(phone.dir.path().join("refuse-source-unmute"), "").unwrap();
    std::fs::write(phone.dir.path().join("refuse-unmute-mic"), "").unwrap();
    let error = service
        .set_audio_route(&id, false, false)
        .await
        .unwrap_err();
    assert_eq!(error_code(&error), "calls_mic_muted");
    assert!(
        error.to_string().contains("Microphone is muted"),
        "expected Microphone is muted error, got: {error}"
    );
    service.hangup(&id, person()).await.unwrap();
}

#[tokio::test]
async fn call_hangup_switches_default_hifi_mic2_top_to_mic1_bottom_and_preserves_external_mic() {
    // 1. Phone pinned to internal HiFi__Mic2__source (Top Mic) with HiFi__Mic1__source (Bottom
    //    Mic) present: call hangup must restore HiFi__Mic1__source as the default speech mic.
    let phone = Phone::new("calls-dsp-hifi-mic1-restore", PATCHED_CARD, "b true\n");
    std::fs::write(phone.dir.path().join("hifi-dual-mics"), "").unwrap();
    std::fs::write(
        phone.dir.path().join("default.source"),
        "alsa_input.platform-sound.HiFi__Mic2__source\n",
    )
    .unwrap();
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    service.set_audio_route(&id, false, false).await.unwrap();
    service.hangup(&id, person()).await.unwrap();
    let default_after = std::fs::read_to_string(phone.dir.path().join("default.source"))
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(
        default_after, "alsa_input.platform-sound.HiFi__Mic1__source",
        "hangup must switch internal Top Mic (Mic2) back to Bottom Mic (Mic1)"
    );
    assert!(
        phone
            .log("pactl.log")
            .iter()
            .any(|line| line == "set-default-source alsa_input.platform-sound.HiFi__Mic1__source"),
        "expected pactl set-default-source to HiFi__Mic1__source: {:?}",
        phone.log("pactl.log")
    );

    // 2. External Bluetooth/headset microphone must never be overridden on hangup.
    let bt_phone = Phone::new("calls-dsp-hifi-bt-preserve", PATCHED_CARD, "b true\n");
    std::fs::write(bt_phone.dir.path().join("hifi-dual-mics"), "").unwrap();
    std::fs::write(
        bt_phone.dir.path().join("default.source"),
        "bluez_input.AA_BB_CC_DD_EE_FF.0\n",
    )
    .unwrap();
    let (bt_service, bt_backend) = bt_phone.service();
    let bt_id = answer_person(&bt_service, &bt_backend).await;
    bt_service
        .set_audio_route(&bt_id, false, false)
        .await
        .unwrap();
    bt_service.hangup(&bt_id, person()).await.unwrap();
    let bt_after = std::fs::read_to_string(bt_phone.dir.path().join("default.source"))
        .unwrap()
        .trim()
        .to_string();
    assert_eq!(
        bt_after, "bluez_input.AA_BB_CC_DD_EE_FF.0",
        "hangup must preserve external Bluetooth/headset default source"
    );
    assert!(
        !bt_phone
            .log("pactl.log")
            .iter()
            .any(|line| line.starts_with("set-default-source ")),
        "must not override external default source: {:?}",
        bt_phone.log("pactl.log")
    );
}

#[tokio::test]
async fn agent_call_mute_silences_playback_mixer_and_pre_arms_handset_mute_for_take_over() {
    let phone = Phone::new("calls-dsp-agent-mute", PATCHED_CARD, "b true\n");
    let before = phone.mixer();
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();

    bridge
        .start_bridge("9", CallAudioUse::KernelVoice)
        .expect("start kernel voice bridge");
    assert_eq!(phone.mixer()[PLAYBACK_MIXER], "on");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Muting an active agent call silences MultiMedia4 uplink playback and keeps handset mic cut.
    bridge
        .set_audio_route("9", true, false)
        .expect("mute agent call");
    assert_eq!(
        phone.mixer()[PLAYBACK_MIXER],
        "off",
        "muting an active agent call must cut agent uplink playback at the DSP"
    );
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Unmuting restores agent uplink playback while keeping handset mic cut.
    bridge
        .set_audio_route("9", false, false)
        .expect("unmute agent call");
    assert_eq!(
        phone.mixer()[PLAYBACK_MIXER],
        "on",
        "unmuting an active agent call must restore agent uplink playback"
    );
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    // Muting again and taking over keeps the handset mic cut (pre-armed mute).
    bridge
        .set_audio_route("9", true, false)
        .expect("re-mute before take over");
    assert_eq!(phone.mixer()[PLAYBACK_MIXER], "off");
    bridge.hand_to_person("9").expect("take over while muted");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "ZERO",
        "take over after muting an agent call must keep the handset mic muted"
    );
    bridge.stop_bridge("9").expect("stop bridge");
    assert_eq!(phone.mixer(), before);
}

/// `aplay` in place of the sound card: every device plays into its own file, and a start is one line of `aplay.log`.
const APLAY: &str = r#"#!/bin/sh
case "$0" in */*) dir=${0%/*} ;; *) dir=. ;; esac
printf '%s\n' "$2" >> "$dir/aplay.log"
exec cat >> "$dir/heard-$2"
"#;

/// `pacat` in place of an ordinary program of the sound service: its running sound follows the default output.
const PACAT: &str = r#"#!/bin/sh
case "$0" in */*) dir=${0%/*} ;; *) dir=. ;; esac
printf '%s\n' "$*" >> "$dir/pacat.log"
[ -f "$dir/player-fails" ] && { printf 'Connection failure: Connection refused\n' >&2; exit 1; }
while [ -f "$dir/service-hangs" ]; do sleep 0.05; done
chunk="$dir/chunk.$$"
while dd bs=640 count=1 iflag=fullblock of="$chunk" 2>/dev/null && [ -s "$chunk" ]; do
	ds=
	IFS= read -r ds < "$dir/default.sink" || true
	cat "$chunk" >> "$dir/heard-$ds"
done
rm -f "$chunk"
"#;

/// `pw-metadata`, where the sound service keeps the output the person chose.
const PW_METADATA: &str = r#"#!/bin/sh
case "$0" in */*) dir=${0%/*} ;; *) dir=. ;; esac
printf '%s\n' "$*" >> "$dir/pw-metadata.log"
while [ -f "$dir/service-hangs" ]; do sleep 0.05; done
KEY=default.configured.audio.sink
case "$*" in
"-n default 0 $KEY")
	printf 'Found "default" metadata 33\n'
	if [ -f "$dir/choice" ]; then
		ch=
		IFS= read -r ch < "$dir/choice" || true
		printf "update: id:0 key:'%s' value:'{\"name\":\"%s\"}' type:'Spa:String:JSON'\n" "$KEY" "$ch"
	fi
	;;
"-n default -d 0 $KEY") rm -f "$dir/choice" ;;
"-n default 0 $KEY {"*"} Spa:String:JSON")
	val=${5#*\"name\":}
	val=${val#*\"}
	val=${val%%\"*}
	printf '%s\n' "$val" > "$dir/choice"
	;;
*) printf 'unexpected pw-metadata args: %s\n' "$*" >&2; exit 64 ;;
esac
"#;

const EAR_SINK: &str = "alsa_output.platform-sound.Voice_Call__Earpiece__sink";
const LOUD_SINK: &str = "alsa_output.platform-sound.Voice_Call__Speaker__sink";
const HIFI_SINK: &str = "alsa_output.platform-sound.HiFi__Speaker__sink";

/// The phone whose call profile has ear and loudspeaker side by side, with the chip's two call switches and what else of
/// the outputs the kernel must leave alone.
fn phone_with_two_outputs(name: &str) -> Phone {
    let mut controls = PATCHED_CARD.to_vec();
    controls.extend([
        (VOICE_EARPIECE, "on"),
        (VOICE_SPEAKER, "off"),
        ("SLIMBUS_0_RX Audio Mixer MultiMedia1", "on"),
        ("SLIMBUS_0_RX Audio Mixer MultiMedia3", "off"),
        ("QUAT_MI2S_RX Audio Mixer MultiMedia3", "on"),
        ("Amp DSP Switch", "on"),
    ]);
    let phone = Phone::new(name, &controls, "b true\n");
    for (name, text) in [
        ("two-outputs", ""),
        ("card.profile", "HiFi\n"),
        ("default.sink", HIFI_SINK),
    ] {
        std::fs::write(phone.dir.path().join(name), text).unwrap();
    }
    for (name, body) in [("aplay", APLAY), ("pacat", PACAT)] {
        let path = phone.dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let standin = phone.dir.path().join("standin");
    let pw_path = phone.dir.path().join("pw-metadata");
    if standin.exists() {
        std::fs::hard_link(&standin, &pw_path).unwrap();
    } else {
        std::fs::write(&pw_path, PW_METADATA).unwrap();
        std::fs::set_permissions(&pw_path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    phone
}

fn agent_bridge(phone: &Phone) -> DspCallBridge {
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();
    bridge.players = AlsaCallBridge::with_binaries("arecord", phone.bin("aplay"))
        .with_sound_service_player(phone.bin("pacat"));
    bridge.output = CallOutput::new(phone.bin("pactl"), phone.bin("pw-metadata"));
    bridge
}

impl Phone {
    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name))
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    /// Where the call sounds: the chip's switch that is on.
    fn call_on_loudspeaker(&self) -> bool {
        let now = self.mixer();
        assert_ne!(
            now[VOICE_EARPIECE], now[VOICE_SPEAKER],
            "one output at a time"
        );
        now[VOICE_SPEAKER] == "on"
    }
}

fn heard(phone: &Phone, device: &str) -> Vec<u8> {
    std::fs::read(phone.dir.path().join(format!("heard-{device}"))).unwrap_or_default()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "{what}");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Rows 1845 and 2267: the running voice of the agent goes with the call, by the sound service's default output. It is one
/// player from the first word to the last, and it never closes for a press.
#[test]
fn row_2267_the_agents_running_voice_goes_with_the_call_until_the_person_takes_over() {
    let phone = phone_with_two_outputs("q6-voice-follows");
    let before = phone.mixer();
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    bridge
        .hand_over("7", CallAudioUse::KernelVoice, false)
        .unwrap();
    let person = bridge.open_person_output(&handle).expect("the ear");
    wait_until("the ear counts", || phone.file("default.sink") == EAR_SINK);
    person.write_16khz_pcm(&[1; 640]).unwrap();
    wait_until("the ear plays", || heard(&phone, EAR_SINK).len() == 640);

    for (press, speaker) in [true, false, true].into_iter().enumerate() {
        let sink = if speaker { LOUD_SINK } else { EAR_SINK };
        let there = heard(&phone, sink).len();
        bridge.set_audio_route("7", false, speaker).unwrap();
        assert_eq!(phone.call_on_loudspeaker(), speaker);
        assert_eq!(phone.mixer()[MIC_MUX], "ZERO", "the microphone stays off");
        wait_until("the output of the call counts", || {
            phone.file("default.sink") == sink
        });
        person.write_16khz_pcm(&[2; 640]).unwrap();
        wait_until("the agent is where the call is", || {
            heard(&phone, sink).len() == there + 640
        });
        assert_eq!(
            phone.log("pacat.log").len(),
            1,
            "press {press}: the same player"
        );
    }

    // A muted agent stays audible to the person.
    bridge.set_audio_route("7", true, true).unwrap();
    assert_eq!(phone.mixer()[PLAYBACK_MIXER], "off");
    let there = heard(&phone, LOUD_SINK).len();
    person.write_16khz_pcm(&[3; 640]).unwrap();
    wait_until("the person hears the muted agent", || {
        heard(&phone, LOUD_SINK).len() == there + 640
    });

    // Take over: the agent is off the phone before the microphone opens, and stays off.
    bridge.hand_over("7", CallAudioUse::Person, false).unwrap();
    assert_eq!(phone.mixer()[MIC_MUX], before[MIC_MUX]);
    person.write_16khz_pcm(&[4; 640]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(heard(&phone, LOUD_SINK).len(), there + 640);
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.mixer(), before);
}

/// One owner each (row 2267): the sound service alone plays on ear and loudspeaker, chariox-ringd alone sets a level, and
/// the kernel writes the call's own switch and nothing else of the outputs. It never writes "off": that would select too.
#[test]
fn row_2267_the_kernel_plays_on_neither_output_and_writes_no_level() {
    let phone = phone_with_two_outputs("q6-one-owner");
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    for speaker in [true, false, true, false, true] {
        person.write_16khz_pcm(&[1; 640]).unwrap();
        bridge.set_audio_route("7", false, speaker).unwrap();
    }
    wait_until("the agent plays", || !phone.log("pacat.log").is_empty());
    bridge.hand_over("7", CallAudioUse::Person, false).unwrap();
    bridge.stop_bridge("7").unwrap();

    assert_eq!(
        phone.log("aplay.log"),
        Vec::<String>::new(),
        "no output of the card is opened"
    );
    let player = phone.log("pacat.log").remove(0);
    assert!(!player.contains("--device"), "it names no output: {player}");
    let outputs: Vec<String> = phone
        .log("cset.log")
        .into_iter()
        .filter(|line| {
            line.contains("_RX ") && !line.contains("SLIMBUS_1_RX")
                || line.contains("Amp")
                || line.contains("Volume")
        })
        .collect();
    let (ear, loud) = (
        format!("{VOICE_EARPIECE}=on"),
        format!("{VOICE_SPEAKER}=on"),
    );
    assert_eq!(
        outputs,
        [&loud, &ear, &loud, &ear, &loud, &ear].map(String::clone)
    );
    assert!(
        !phone
            .log("pactl.log")
            .iter()
            .any(|line| line.starts_with("set-card-profile")),
        "no profile is changed for a press"
    );
}

/// Presses faster than the sound service follows: the last one counts, and none is waited for.
#[test]
fn row_2267_the_last_of_two_quick_presses_counts() {
    let phone = phone_with_two_outputs("q6-quick-presses");
    let bridge = agent_bridge(&phone);
    bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    wait_until("the ear counts", || phone.file("default.sink") == EAR_SINK);
    let hangs = phone.dir.path().join("service-hangs");
    for last in [true, false] {
        std::fs::write(&hangs, "").unwrap();
        for speaker in [last, !last, last] {
            bridge.set_audio_route("7", false, speaker).unwrap();
        }
        std::fs::remove_file(&hangs).unwrap();
        assert_eq!(phone.call_on_loudspeaker(), last);
        wait_until("the last press counts", || {
            phone.file("default.sink") == if last { LOUD_SINK } else { EAR_SINK }
        });
    }
    bridge.set_audio_route("7", false, true).unwrap();
    bridge.stop_bridge("7").unwrap();
    assert!(
        !phone.call_on_loudspeaker(),
        "a hang-up right after a press ends at the ear"
    );
}

/// The sound service stands still: the call moves, is muted and ends all the same, the agent's voice for the person costs
/// the caller nothing, and the person hears it at the right output once the service answers.
#[test]
fn row_2267_a_sound_service_that_hangs_holds_up_no_press_no_mute_and_no_hang_up() {
    let phone = phone_with_two_outputs("q6-service-hangs");
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    wait_until("the ear counts", || phone.file("default.sink") == EAR_SINK);
    let hangs = phone.dir.path().join("service-hangs");
    std::fs::write(&hangs, "").unwrap();

    let limit = std::time::Duration::from_secs(1);
    let quick = |what: &str, act: &dyn Fn()| {
        let started = std::time::Instant::now();
        act();
        let took = started.elapsed();
        assert!(took < limit, "{what} took {took:?}");
    };
    quick("the press", &|| {
        bridge.set_audio_route("7", false, true).unwrap()
    });
    assert!(phone.call_on_loudspeaker());
    quick("the mute", &|| {
        bridge.set_audio_route("7", true, true).unwrap()
    });
    quick("the unmute", &|| {
        bridge.set_audio_route("7", false, true).unwrap()
    });
    // Eight seconds of words at once: more than the player's pipe and its queue hold.
    quick("the agent's words", &|| {
        for _ in 0..400 {
            person.write_16khz_pcm(&[1; 640]).unwrap();
        }
    });
    std::thread::sleep(std::time::Duration::from_millis(200));
    quick("a caller who interrupts", &|| {
        person.stop_playback().unwrap()
    });
    quick("the person who takes over", &|| {
        bridge.hand_over("7", CallAudioUse::Person, false).unwrap()
    });
    quick("the person's mute", &|| {
        bridge.set_audio_route("7", true, true).unwrap()
    });
    quick("the person's unmute", &|| {
        bridge.set_audio_route("7", false, true).unwrap()
    });
    assert_ne!(phone.mixer()[MIC_MUX], "ZERO", "the person talks");

    std::fs::remove_file(&hangs).unwrap();
    wait_until("the last press counts", || {
        phone.file("default.sink") == LOUD_SINK
    });
    std::fs::write(&hangs, "").unwrap();
    quick("the hang-up's way back to the ear", &|| {
        bridge.set_audio_route("7", false, false).unwrap()
    });
    std::fs::remove_file(&hangs).unwrap();
    bridge.stop_bridge("7").unwrap();
}

/// The call borrows the sound service's choice of output and gives it back: also when there was none (else a headset would
/// no longer take over), and never over a choice the person made meanwhile.
#[test]
fn row_2267_the_stored_choice_of_output_is_after_the_call_as_it_was_before() {
    let headset = "bluez_output.AA_BB_CC_DD_EE_FF.1";
    for (before, during, after) in [
        (None, None, ""),
        (Some(headset), None, headset),
        // Left over from a call in which the kernel ended.
        (Some(LOUD_SINK), None, ""),
        (None, Some(headset), headset),
    ] {
        let phone = phone_with_two_outputs("q6-choice");
        let choice = phone.dir.path().join("choice");
        if let Some(before) = before {
            std::fs::write(&choice, before).unwrap();
        }
        let bridge = agent_bridge(&phone);
        for call in ["7", "8"] {
            bridge.start_bridge(call, CallAudioUse::Person).unwrap();
            wait_until("the ear counts", || phone.file("choice") == EAR_SINK);
            bridge.set_audio_route(call, false, true).unwrap();
            wait_until("the loudspeaker counts", || {
                phone.file("choice") == LOUD_SINK
            });
            if let Some(during) = during {
                std::fs::write(&choice, during).unwrap();
            }
            bridge.stop_bridge(call).unwrap();
            if call == "8" {
                wait_until("the choice is back", || phone.file("choice") == after);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(
            phone.file("choice"),
            after,
            "before {before:?}, during {during:?}"
        );
        assert_eq!(choice.exists(), !after.is_empty());
    }
}

/// A press that does not succeed ends where the call really is, with the microphone back.
#[test]
fn row_2267_a_refused_press_leaves_the_call_at_the_ear_with_the_microphone_on() {
    // The chip does not take the switch.
    let phone = phone_with_two_outputs("q6-switch-stuck");
    let bridge = agent_bridge(&phone);
    bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    let microphone = phone.mixer()[MIC_MUX].clone();
    let table = phone.file("controls.tsv");
    std::fs::write(phone.dir.path().join("voice-output-stuck"), "").unwrap();
    let error = bridge.set_audio_route("7", false, true).unwrap_err();
    assert!(
        ["calls_audio_speaker_unverified", "calls_audio_not_restored"]
            .contains(&error_code(&error)),
        "{error}"
    );
    std::fs::remove_file(phone.dir.path().join("voice-output-stuck")).unwrap();
    std::fs::write(phone.dir.path().join("controls.tsv"), table + "\n").unwrap();
    bridge.stop_bridge("7").unwrap();

    // The voice stream does not open on the loudspeaker.
    let mut phone = phone_with_two_outputs("q6-stream");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let bridge = agent_bridge(&phone);
    bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    wait_until("the ear counts", || phone.file("default.sink") == EAR_SINK);
    let replies: Vec<Option<&[u8]>> = vec![Some(b"0"), Some(b"1")];
    let served = VoiceOwner::serve(listener, phone.dir.path().join("card.profile"), replies);
    let error = bridge.set_audio_route("7", false, true).unwrap_err();
    assert_eq!(error_code(&error), "calls_audio_stream_failed");
    assert_eq!(
        served.join().unwrap().len(),
        2,
        "the stream opens again at the ear"
    );
    assert!(!phone.call_on_loudspeaker());
    assert_eq!(phone.mixer()[MIC_MUX], microphone);
    let route = bridge.audio_route("7").unwrap();
    assert!(!route.speaker && !route.muted);
    assert_eq!(phone.file("default.sink"), EAR_SINK);
    bridge.stop_bridge("7").unwrap();
}

/// A press whose voice stream does not open can still have moved the call. The sound service's output, what the clients see
/// and the chip's switch then agree, wherever the call ended up.
#[test]
fn row_2267_after_a_failed_press_the_output_follows_the_call() {
    const EAR_FAILS: &str = "SLIMBUS_0_RX Voice Mixer VoiceMMode1=on";
    const LOUD_FAILS: &str = "QUAT_MI2S_RX Voice Mixer VoiceMMode1=on";
    assert!(EAR_FAILS.starts_with(VOICE_EARPIECE) && LOUD_FAILS.starts_with(VOICE_SPEAKER));
    // Was the call on the loudspeaker, which switches fail after that, how many streams open badly and well, and where
    // does the call end up?
    let cases: [(bool, &[&str], usize, usize, bool); 3] = [
        // Back to the ear: the call goes there, and stays there when the stream fails.
        (true, &[], 1, 1, false),
        // To the loudspeaker: the stream fails and the way back to the ear as well.
        (false, &[EAR_FAILS], 1, 0, true),
        // No switch takes: the call never left the ear.
        (false, &[EAR_FAILS, LOUD_FAILS], 0, 0, false),
    ];
    for (from, fails, bad, good, ends) in cases {
        let mut replies: Vec<Option<&[u8]>> = vec![Some(b"0"); bad];
        replies.extend(vec![Some(&b"1"[..]); good]);
        let mut phone = phone_with_two_outputs("q6-failed-press");
        let (owner, listener) = VoiceOwner::bind(&phone);
        let mut bridge = agent_bridge(&phone);
        bridge.start_bridge("7", CallAudioUse::Person).unwrap();
        if from {
            bridge.set_audio_route("7", false, true).unwrap();
        }
        let sink = |speaker| if speaker { LOUD_SINK } else { EAR_SINK };
        wait_until("the output counts", || {
            phone.file("default.sink") == sink(from)
        });
        phone.socket = Some(owner.path.clone());
        bridge.voice_socket = phone.socket.clone();
        std::fs::write(phone.dir.path().join("fail-cset"), fails.join("\n")).unwrap();
        let served = VoiceOwner::serve(listener, phone.dir.path().join("card.profile"), replies);
        bridge.set_audio_route("7", false, !from).unwrap_err();
        served.join().unwrap();
        assert_eq!(phone.call_on_loudspeaker(), ends, "from {from}: the chip");
        assert_eq!(
            bridge.audio_route("7").unwrap().speaker,
            ends,
            "from {from}: what the clients see"
        );
        wait_until("the sound service's output follows the call", || {
            phone.file("default.sink") == sink(ends)
        });
        std::fs::remove_file(phone.dir.path().join("fail-cset")).unwrap();
        bridge.stop_bridge("7").unwrap();
    }
}

/// Where the bridge moves the call, the codec's cut is the mute. A failed press does not ask the sound service either: it
/// may hang, and it would keep the microphone muted after the call.
#[test]
fn row_2267_a_failed_press_on_a_muted_call_does_not_ask_the_sound_service() {
    let mut phone = phone_with_two_outputs("q6-failed-press-muted");
    let (owner, listener) = VoiceOwner::bind(&phone);
    let mut bridge = agent_bridge(&phone);
    bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    bridge.set_audio_route("7", true, false).unwrap();
    phone.socket = Some(owner.path.clone());
    bridge.voice_socket = phone.socket.clone();
    let replies: Vec<Option<&[u8]>> = vec![Some(b"0"), Some(b"1")];
    let served = VoiceOwner::serve(listener, phone.dir.path().join("card.profile"), replies);
    bridge.set_audio_route("7", true, true).unwrap_err();
    served.join().unwrap();
    assert!(bridge.audio_route("7").unwrap().muted);
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    let asked: Vec<String> = phone
        .log("busctl.log")
        .into_iter()
        .filter(|line| line.contains("MuteMic b true"))
        .collect();
    assert_eq!(asked, Vec::<String>::new());
    assert!(!phone.source_muted());
    bridge.voice_socket = None;
    bridge.stop_bridge("7").unwrap();
    assert!(!phone.source_muted(), "after the call");
}

/// The thread that gives the choice of output back works in the test's directory: the bridge waits for it at its end.
#[test]
fn row_2267_a_dropped_bridge_leaves_no_thread_behind_in_a_test() {
    let phone = phone_with_two_outputs("q6-dropped");
    let bridge = agent_bridge(&phone);
    bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    wait_until("the ear counts", || phone.file("choice") == EAR_SINK);
    let hangs = phone.dir.path().join("service-hangs");
    std::fs::write(&hangs, "").unwrap();
    bridge.stop_bridge("7").unwrap();
    let answers = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        std::fs::remove_file(hangs).unwrap();
    });
    drop(bridge);
    assert_eq!(phone.file("choice"), "", "the choice is back already");
    answers.join().unwrap();
}

#[test]
fn row_1845_a_muted_microphone_is_no_muted_agent_and_is_muted_again_after_take_over() {
    let phone = phone_with_two_outputs("q6-own-mutes");
    let before = phone.mixer();
    let bridge = agent_bridge(&phone);
    bridge.start_bridge("7", CallAudioUse::Person).unwrap();
    bridge.set_audio_route("7", true, false).unwrap();

    bridge
        .hand_over("7", CallAudioUse::KernelVoice, false)
        .unwrap();
    assert_eq!(
        phone.mixer()[PLAYBACK_MIXER],
        "on",
        "the caller hears the agent"
    );
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    let writes = phone.log("cset.log").len();
    bridge.hand_over("7", CallAudioUse::Person, true).unwrap();
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    assert!(
        !phone.log("cset.log")[writes..].contains(&format!("{MIC_MUX}=DEC7")),
        "a muted microphone never opens on the way back"
    );
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.mixer(), before);
}

#[test]
fn row_1845_a_phone_output_that_fails_leaves_the_call_alone_and_is_not_started_in_a_loop() {
    let phone = phone_with_two_outputs("q6-person-busy");
    std::fs::write(phone.dir.path().join("player-fails"), "").unwrap();
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    let started = std::time::Instant::now();
    while started.elapsed() < std::time::Duration::from_millis(600) {
        person.write_16khz_pcm(&[1; 640]).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let starts = phone.log("pacat.log").len();
    assert!((1..=3).contains(&starts), "{starts} starts in 600 ms");
    bridge.stop_bridge("7").unwrap();

    // A card without the call's own switches: no output, the call goes on.
    let stock = Phone::new("q6-person-none", PATCHED_CARD, "b true\n");
    let before = stock.mixer();
    let bridge = agent_bridge(&stock);
    let handle = bridge.start_bridge("8", CallAudioUse::KernelVoice).unwrap();
    assert!(bridge.open_person_output(&handle).is_none());
    bridge.set_audio_route("8", false, true).unwrap();
    bridge.stop_bridge("8").unwrap();
    assert_eq!(stock.mixer(), before);
}

/// The agent cannot have the call's sound: the person keeps the call with their microphone as it was, and muting and
/// unmuting it goes on working (row 1845).
#[test]
fn row_1845_a_refused_hand_over_gives_the_person_their_microphone_back() {
    for muted in [true, false] {
        let phone = phone_with_two_outputs("q6-hand-over-refused");
        let before = phone.mixer();
        let bridge = agent_bridge(&phone);
        bridge.start_bridge("7", CallAudioUse::Person).unwrap();
        bridge.set_audio_route("7", muted, false).unwrap();
        let fails = phone.dir.path().join("fail-cset");
        std::fs::write(&fails, format!("{PLAYBACK_MIXER}=on\n")).unwrap();

        assert!(bridge
            .hand_over("7", CallAudioUse::KernelVoice, false)
            .is_err());
        let microphone = |muted: bool| {
            if muted {
                "ZERO"
            } else {
                before[MIC_MUX].as_str()
            }
        };
        assert_eq!(phone.mixer()[MIC_MUX], microphone(muted), "muted {muted}");
        assert_eq!(bridge.audio_route("7").unwrap().muted, muted);
        for muted in [false, true, false] {
            bridge.set_audio_route("7", muted, false).unwrap();
            assert_eq!(phone.mixer()[MIC_MUX], microphone(muted));
        }

        std::fs::remove_file(fails).unwrap();
        bridge
            .hand_over("7", CallAudioUse::KernelVoice, false)
            .expect("the next press works");
        assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
        assert_eq!(phone.mixer()[PLAYBACK_MIXER], "on");
        bridge.stop_bridge("7").unwrap();
        assert_eq!(phone.mixer(), before);
    }
}

/// The person takes the call over while the agent's voice still opens: nothing of the agent opens on the phone.
#[test]
fn row_1845_no_agent_sound_opens_on_a_call_the_person_has_taken_over() {
    let phone = phone_with_two_outputs("q6-person-took-over");
    let before = phone.mixer();
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    bridge.hand_over("7", CallAudioUse::Person, false).unwrap();
    assert!(bridge.open_person_output(&handle).is_none());
    bridge.stop_bridge("7").unwrap();
    assert_eq!(phone.mixer(), before);
}

/// Between two replies the person's player closes; the next reply starts it again at once and loses nothing.
#[test]
fn row_1845_the_persons_player_closes_between_two_replies() {
    let phone = phone_with_two_outputs("q6-person-turns");
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    wait_until("the ear counts", || phone.file("default.sink") == EAR_SINK);
    for reply in 1..=3 {
        for _ in 0..2 {
            person.write_16khz_pcm(&[1; 640]).unwrap();
        }
        person.finish_turn_playback().unwrap();
        wait_until("the reply plays whole", || {
            heard(&phone, EAR_SINK).len() == reply * 1280
        });
        assert_eq!(phone.log("pacat.log").len(), reply, "one player per reply");
    }
    bridge.stop_bridge("7").unwrap();
}

/// Row 2633: when the previous reply's player start is only observed at the start of the next reply,
/// the next reply's own player start must not look like a failing-player restart and drop frames.
#[test]
fn row_2633_reply_after_late_previous_spawn_plays_whole_without_load() {
    let phone = phone_with_two_outputs("q6-row2633-late-spawn");
    let bridge = agent_bridge(&phone);
    let handle = bridge.start_bridge("7", CallAudioUse::KernelVoice).unwrap();
    let person = bridge.open_person_output(&handle).unwrap();
    wait_until("the ear counts", || phone.file("default.sink") == EAR_SINK);

    // Reply 1 writes one frame before the background writer has spawned its first player, then ends.
    person.write_16khz_pcm(&[1; 640]).unwrap();
    person.finish_turn_playback().unwrap();
    wait_until("reply 1 plays whole", || {
        heard(&phone, EAR_SINK).len() == 640
    });
    assert_eq!(phone.log("pacat.log").len(), 1);

    // Reply 2 writes frame 1 and waits until reply 2's player has spawned and played frame 1,
    // then writes frame 2 (like a real 20 ms frame stream). Frame 2 must not be dropped.
    person.write_16khz_pcm(&[2; 640]).unwrap();
    wait_until("reply 2 frame 1 plays", || {
        heard(&phone, EAR_SINK).len() == 1280
    });
    assert_eq!(phone.log("pacat.log").len(), 2);

    person.write_16khz_pcm(&[3; 640]).unwrap();
    person.finish_turn_playback().unwrap();
    wait_until("reply 2 plays whole", || {
        heard(&phone, EAR_SINK).len() == 1920
    });
    assert_eq!(phone.log("pacat.log").len(), 2, "one player per reply");
    bridge.stop_bridge("7").unwrap();
}

/// The modem of [`MockModemBackend`], writing what it does with a call into the log of the sound card's switches, so that
/// both stand in one order.
struct ModemOnTheCardsLog {
    inner: Arc<MockModemBackend>,
    log: std::path::PathBuf,
    accept: Accept,
    /// The phone service answers nothing, whatever it is asked.
    silent: std::sync::atomic::AtomicBool,
    /// The modem itself can be told to reject a call, past the phone service (a Qualcomm phone).
    direct_reject: std::sync::atomic::AtomicBool,
}

/// What becomes of "accept".
#[derive(Clone, Copy, PartialEq)]
enum Accept {
    Taken,
    /// The modem refuses; the call rings on.
    Refused,
    /// The modem connects the call and the answer gets lost.
    AnswerLost,
    /// As before, and from then on the phone service is silent.
    ThenSilent,
    /// The wait for the answer ends first; the modem connects the call right after the next look at it.
    ComesLate,
}

const ACCEPTED: &str = "modem: accepted";
const ENDED: &str = "modem: ended";

impl ModemOnTheCardsLog {
    fn reachable(&self) -> Result<(), DaemonError> {
        if self.silent.load(Ordering::SeqCst) {
            return Err(super::refuse(
                "calls_modem_unavailable",
                "Phone service is unavailable.",
                true,
            ));
        }
        Ok(())
    }

    fn write(log: &Path, line: &str) {
        use std::io::Write as _;
        writeln!(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .unwrap(),
            "{line}"
        )
        .unwrap();
    }
}

impl ModemBackend for ModemOnTheCardsLog {
    fn list_modems(&self) -> ModemFuture<'_, Vec<ModemInfo>> {
        self.inner.list_modems()
    }
    fn list_calls(&self, modem_id: &str) -> ModemFuture<'_, Vec<ModemCall>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            let mut seen = Vec::new();
            for call_id in self.list_call_ids(&modem_id).await? {
                seen.push(self.read_call(&modem_id, &call_id).await?);
            }
            Ok(seen)
        })
    }
    fn list_call_ids(&self, modem_id: &str) -> ModemFuture<'_, Vec<String>> {
        let modem_id = modem_id.to_string();
        Box::pin(async move {
            self.reachable()?;
            self.inner.list_call_ids(&modem_id).await
        })
    }
    fn try_network_reject_incoming(
        &self,
        modem_id: &str,
        call_id: &str,
        _number: Option<&str>,
        _deadline: std::time::Instant,
        _retry_delays: &'static [std::time::Duration],
    ) -> ModemFuture<'_, Option<Result<(), DaemonError>>> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            if !self.direct_reject.load(Ordering::SeqCst) {
                return Ok(None);
            }
            self.inner.hangup_call(&modem_id, &call_id).await?;
            Self::write(&self.log, ENDED);
            Ok(Some(Ok(())))
        })
    }
    fn read_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            self.reachable()?;
            let seen = self.inner.read_call(&modem_id, &call_id).await?;
            if self.accept == Accept::ComesLate && seen.state == ModemCallState::RingingIn {
                Self::write(&self.log, ACCEPTED);
                self.inner.accept_call(&modem_id, &call_id).await?;
            }
            Ok(seen)
        })
    }
    fn delete_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        self.inner.delete_call(modem_id, call_id)
    }
    fn create_and_start_call(&self, modem_id: &str, number: &str) -> ModemFuture<'_, ModemCall> {
        self.inner.create_and_start_call(modem_id, number)
    }
    fn accept_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ModemCall> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            let code = match self.accept {
                Accept::Refused => "calls_modem_command_failed",
                Accept::ComesLate => "calls_modem_unavailable",
                Accept::Taken | Accept::AnswerLost | Accept::ThenSilent => {
                    Self::write(&self.log, ACCEPTED);
                    let call = self.inner.accept_call(&modem_id, &call_id).await?;
                    if self.accept == Accept::Taken {
                        return Ok(call);
                    }
                    self.silent
                        .store(self.accept == Accept::ThenSilent, Ordering::SeqCst);
                    "calls_modem_unavailable"
                }
            };
            Err(super::refuse(code, "accept did not go through", true))
        })
    }
    fn hangup_call(&self, modem_id: &str, call_id: &str) -> ModemFuture<'_, ()> {
        let (modem_id, call_id) = (modem_id.to_string(), call_id.to_string());
        Box::pin(async move {
            self.reachable()?;
            self.inner.hangup_call(&modem_id, &call_id).await?;
            Self::write(&self.log, ENDED);
            Ok(())
        })
    }
    fn send_dtmf(&self, modem_id: &str, call_id: &str, tones: &str) -> ModemFuture<'_, ()> {
        self.inner.send_dtmf(modem_id, call_id, tones)
    }
}

impl Phone {
    /// A phone whose "Voice Call" sound profile puts the microphone on the line, as the OnePlus 6's does.
    fn with_live_profile(name: &str) -> Self {
        let phone = Self::new(name, PATCHED_CARD, "b true\n");
        std::fs::write(phone.dir.path().join("verb-opens-microphone"), "").unwrap();
        phone
    }

    fn service_on_one_log(
        &self,
        accept: Accept,
    ) -> (
        Arc<CallService>,
        Arc<MockModemBackend>,
        Arc<ModemOnTheCardsLog>,
    ) {
        self.service_trying_again(accept, UNACCEPTED_RETRY_DELAYS)
    }

    fn service_trying_again(
        &self,
        accept: Accept,
        retry_delays: &'static [std::time::Duration],
    ) -> (
        Arc<CallService>,
        Arc<MockModemBackend>,
        Arc<ModemOnTheCardsLog>,
    ) {
        let inner = Arc::new(MockModemBackend::new());
        let backend = Arc::new(ModemOnTheCardsLog {
            inner: Arc::clone(&inner),
            log: self.dir.path().join("cset.log"),
            accept,
            silent: Default::default(),
            direct_reject: Default::default(),
        });
        let mut bridge =
            DspCallBridge::with_binaries(self.bin("amixer"), self.bin("busctl"), self.bin("pactl"));
        bridge.voice_socket = None;
        let state = self.dir.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let mut service = CallService::build(
            state,
            Arc::clone(&backend) as Arc<dyn ModemBackend>,
            Arc::new(bridge),
        );
        service.unaccepted_retry_delays = retry_delays;
        (service.into_arc(), inner, backend)
    }

    /// The moments from accepting to the end at which the microphone was on the line, each with what put it there.
    fn microphone_on_the_line(&self) -> Vec<String> {
        let switch = format!("{MIC_MUX}=");
        let (mut on, mut connected, mut moments) = (true, false, Vec::new());
        for line in self.log("cset.log") {
            match line.as_str() {
                ACCEPTED => connected = true,
                ENDED => connected = false,
                _ => match line.strip_prefix(&switch) {
                    Some("ZERO") => on = false,
                    Some("cut ignored") | None => {}
                    Some(_) => on = true,
                },
            }
            if on && connected {
                moments.push(line);
            }
        }
        moments
    }
}

#[tokio::test]
async fn row_1904_the_microphone_is_never_on_the_line_when_the_agent_answers() {
    let phone = Phone::with_live_profile("calls-1904-answer");
    let (service, modem, _) = phone.service_on_one_log(Accept::Taken);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect("answer");
    // The person changes the agent's part on the way: Mute, Speaker, and back.
    for (muted, speaker) in [(true, false), (true, true), (false, true), (false, false)] {
        service
            .bridge
            .set_audio_route(&call.id, muted, speaker)
            .expect("route");
    }
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    service.hangup_call("0", &call.id).await.expect("hang up");

    assert!(phone.log("cset.log").iter().any(|line| line == ACCEPTED));
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before, "given back after the end");
}

#[tokio::test]
async fn row_1904_a_microphone_that_stays_on_leaves_the_call_ringing() {
    let phone = Phone::with_live_profile("calls-1904-stays-on");
    std::fs::write(phone.dir.path().join("ignore-cut"), "").unwrap();
    let (service, modem, _) = phone.service_on_one_log(Accept::Taken);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    let error = service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("the caller would hear the room");

    assert_eq!(error_code(&error), MICROPHONE_STAYED_ON);
    assert!(!phone.log("cset.log").iter().any(|line| line == ACCEPTED));
    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::RingingIn
    );
    assert_eq!(phone.mixer(), before);
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)],
        "the phone is out of call mode, so it rings on"
    );
    assert!(service.active_calls().is_empty());

    // The person can still take it themselves.
    service
        .answer_call("0", &call.id, CallAudioUse::Person)
        .await
        .expect("the person answers");
    service.audio_settled().await;
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
}

#[tokio::test]
async fn row_1904_a_lost_accept_ends_the_call_before_the_microphone_comes_back() {
    let phone = Phone::with_live_profile("calls-1904-lost-accept");
    let (service, modem, _) = phone.service_on_one_log(Accept::AnswerLost);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("no answer from the modem");

    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::Terminated
    );
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before);
}

#[tokio::test]
async fn row_1904_a_refused_accept_leaves_the_call_ringing_with_the_sound_given_back() {
    let phone = Phone::with_live_profile("calls-1904-refused-accept");
    let (service, modem, _) = phone.service_on_one_log(Accept::Refused);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("refused");

    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::RingingIn
    );
    assert_eq!(phone.mixer(), before);
    assert_eq!(
        phone.log("busctl.log"),
        vec![select_mode(1), select_mode(0)]
    );
}

/// The wait for "accept" ends while the modem still works on it: a call that rings now may be connected in a moment.
#[tokio::test]
async fn row_1904_a_call_that_may_still_be_accepted_is_ended_first() {
    let phone = Phone::with_live_profile("calls-1904-late-accept");
    let (service, modem, _) = phone.service_on_one_log(Accept::ComesLate);
    let before = phone.mixer();
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();

    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("no answer in time");

    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::Terminated
    );
    assert_eq!(phone.mixer(), before);
    assert!(service.active_calls().is_empty());
}

/// The phone service falls silent with the call connected: nothing says that it ended, so the microphone stays off.
/// The phone tries again by itself, without a signal of the modem, and gives the microphone back after the end.
#[tokio::test]
async fn row_1904_the_microphone_stays_off_while_the_end_of_the_call_is_not_known() {
    let phone = Phone::with_live_profile("calls-1904-silent-service");
    let (service, modem, backend) = phone.service_on_one_log(Accept::ThenSilent);
    let before = phone.mixer();
    let call = answered_into_silence(&phone, &service, &modem).await;
    assert!(service.active_calls()[0].unaccepted);
    let error = service
        .answer_call("0", &call.id, CallAudioUse::Person)
        .await
        .expect_err("the call is being ended");
    assert_eq!(error_code(&error), "call_ending");

    backend.silent.store(false, Ordering::SeqCst);
    for _ in 0..300 {
        if service.open_calls().is_empty() && service.active_calls().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(service.open_calls().is_empty(), "ended by the phone itself");
    assert!(service.active_calls().is_empty());
    service.audio_settled().await;

    assert_eq!(
        modem.get_call("0", &call.id).unwrap().state,
        ModemCallState::Terminated
    );
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before, "given back after the end");
    assert_eq!(service.take_unpublished().len(), 1, "stored and shown");
}

/// Far longer than a test: here only the person ends the call.
const NOT_BY_ITSELF: &[std::time::Duration] = &[std::time::Duration::from_secs(600)];

/// A ringing call the agent took while the phone service fell silent.
async fn answered_into_silence(
    phone: &Phone,
    service: &Arc<CallService>,
    modem: &MockModemBackend,
) -> ModemCall {
    service.watch_modem().await;
    let call = modem.simulate_incoming_call("0", "+14155550101").unwrap();
    service.reconcile(0).await.expect("the call rings");
    service
        .answer_call("0", &call.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("the phone service is silent");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");
    call
}

/// Decline goes past the silent phone service to the modem: the call is over, so its audio is too.
#[tokio::test]
async fn row_1904_declining_a_call_that_is_being_ended_gives_the_microphone_back() {
    let phone = Phone::with_live_profile("calls-1904-decline");
    let (service, modem, backend) = phone.service_trying_again(Accept::ThenSilent, NOT_BY_ITSELF);
    let before = phone.mixer();
    answered_into_silence(&phone, &service, &modem).await;
    let open = service.open_calls().remove(0);

    backend.direct_reject.store(true, Ordering::SeqCst);
    let declined = service
        .decline(&open.call_id, person())
        .await
        .expect("the modem rejects the call itself");
    assert_eq!(
        declined.state,
        crate::local::CallState::Ended {
            reason: crate::local::CallEndReason::Declined
        }
    );
    service.audio_settled().await;
    assert!(service.active_calls().is_empty());
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before);

    // The next call gets its audio.
    let next = modem.simulate_incoming_call("0", "+14155550102").unwrap();
    // The stand-in loses this answer too: the audio was set up before it, and is given back after the end.
    let error = service
        .answer_call("0", &next.id, CallAudioUse::KernelVoice)
        .await
        .expect_err("the answer is lost");
    assert_eq!(error_code(&error), "calls_modem_unavailable");
    assert_eq!(
        phone.log("busctl.log"),
        vec![
            select_mode(1),
            select_mode(0),
            select_mode(1),
            select_mode(0)
        ]
    );
    assert_eq!(phone.mixer(), before);
}

/// The person can hang up a call that is being ended, although it still counts as ringing; while the phone service is
/// silent they are told that it is not over.
#[tokio::test]
async fn row_1904_the_person_can_hang_up_a_call_that_is_being_ended() {
    let phone = Phone::with_live_profile("calls-1904-hang-up");
    let (service, modem, backend) = phone.service_trying_again(Accept::ThenSilent, NOT_BY_ITSELF);
    let before = phone.mixer();
    answered_into_silence(&phone, &service, &modem).await;
    let open = service.open_calls().remove(0);

    let error = service
        .hangup(&open.call_id, person())
        .await
        .expect_err("nobody knows whether the call is over");
    assert_eq!(error_code(&error), "call_ending");
    assert_eq!(phone.mixer()[MIC_MUX], "ZERO");

    backend.silent.store(false, Ordering::SeqCst);
    service
        .hangup(&open.call_id, person())
        .await
        .expect("the call ends");
    service.audio_settled().await;
    assert!(service.open_calls().is_empty());
    assert!(service.active_calls().is_empty());
    assert_eq!(phone.microphone_on_the_line(), Vec::<String>::new());
    assert_eq!(phone.mixer(), before);
}

/// The hand-over in the middle of a call: the microphone goes off once and stays off to the end; when it does not go
/// off, the person keeps the call.
#[test]
fn row_1904_a_hand_over_never_leaves_the_microphone_on() {
    let phone = Phone::with_live_profile("calls-1904-hand-over");
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = None;
    bridge
        .start_bridge("7", CallAudioUse::Person)
        .expect("the person's call");

    std::fs::write(phone.dir.path().join("ignore-cut"), "").unwrap();
    let error = bridge
        .hand_over("7", CallAudioUse::KernelVoice, false)
        .expect_err("the microphone stayed on");
    assert_eq!(error_code(&error), MICROPHONE_STAYED_ON);
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7", "the person talks on");
    std::fs::remove_file(phone.dir.path().join("ignore-cut")).unwrap();

    for person_muted in [false, true] {
        bridge
            .set_audio_route("7", person_muted, false)
            .expect("the person's own mute");
        let from = phone.log("cset.log").len();
        bridge
            .hand_over("7", CallAudioUse::KernelVoice, false)
            .expect("hand over");
        for (muted, speaker) in [(false, true), (true, true), (true, false), (false, false)] {
            bridge.set_audio_route("7", muted, speaker).expect("route");
        }
        let log = phone.log("cset.log");
        let switched: Vec<&String> = log[from..]
            .iter()
            .filter(|line| line.starts_with(MIC_MUX))
            .collect();
        assert!(!switched.is_empty());
        assert!(
            switched.iter().all(|line| line.ends_with("=ZERO")),
            "{switched:?}"
        );
        bridge
            .hand_over("7", CallAudioUse::Person, person_muted)
            .expect("take over");
    }
    bridge.stop_bridge("7").expect("stop");
}

/// Row 2238: on a card with the call's own DSP output switches, pressing loudspeaker moves the call
/// at the chip without asking the sound service to switch its card profile (which can hang 5 s and
/// refuse), and the person keeps their microphone.
#[test]
fn row_2238_loudspeaker_switches_at_chip_when_sound_service_refuses() {
    let phone = phone_with_two_outputs("calls-2238-chip");
    std::fs::write(phone.dir.path().join("no-speaker-profile"), "").unwrap();
    let mut bridge = agent_bridge(&phone);
    bridge.voice_socket = None;
    bridge
        .start_bridge("7", CallAudioUse::Person)
        .expect("person call starts");

    bridge
        .set_audio_route("7", false, true)
        .expect("chip loudspeaker switch succeeds even without a speaker card profile");
    assert_eq!(phone.mixer()[MIC_MUX], "DEC7");
    assert!(phone.call_on_loudspeaker());
    bridge.stop_bridge("7").expect("stop");
}

/// Row 2238: if a loudspeaker switch is refused on a person's unmuted call (even when rollback
/// cannot confirm the voice stream), the person's microphone is still given back so the other side
/// keeps hearing them.
#[tokio::test]
async fn row_2238_refused_loudspeaker_gives_the_person_their_microphone_back() {
    let mut phone = Phone::new("calls-2238-mic-back", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let (service, backend) = phone.service();
    let id = answer_person(&service, &backend).await;
    let profile = phone.dir.path().join("card.profile");
    let replies: Vec<Option<&[u8]>> = vec![Some(b"0"), Some(b"0")];
    let served = VoiceOwner::serve(listener, profile, replies);

    let error = service
        .set_audio_route(&id, false, true)
        .await
        .expect_err("loudspeaker switch is refused");
    assert_eq!(error_code(&error), "calls_audio_not_restored");
    assert_eq!(
        phone.mixer()[MIC_MUX],
        "DEC7",
        "the other side must still hear the person after a refused loudspeaker press"
    );
    let audio = service.open_call(&id).unwrap().audio;
    assert!(!audio.muted, "person call must not be left muted");
    served.join().unwrap();
    service.hangup(&id, person()).await.unwrap();
}

#[test]
fn reopen_before_active_then_active_rearms_in_call_playback_and_record_and_verifies_readback() {
    use super::dsp_bridge::IN_CALL_SWITCHES;

    let mut phone = Phone::new("rearm-incall-active", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let profile = phone.dir.path().join("card.profile");
    let served = VoiceOwner::serve(listener, profile, vec![Some(b"1"), Some(b"1")]);
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();

    // 1. Outgoing agent call starts while dialling (speaker OFF).
    let _handle = bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
    let log_after_start = phone.log("cset.log").len();

    // 2. Speaker pressed ON before active: reopens voice stream and re-arms all in-call switches.
    bridge.set_audio_route("1", false, true).unwrap();
    let reopen_writes = phone.log("cset.log")[log_after_start..].to_vec();
    for switch in IN_CALL_SWITCHES {
        let off_pos = reopen_writes
            .iter()
            .position(|line| line == &format!("{switch}=off"))
            .unwrap_or_else(|| panic!("expected {switch}=off after reopen: {reopen_writes:?}"));
        let on_pos = reopen_writes
            .iter()
            .rposition(|line| line == &format!("{switch}=on"))
            .unwrap_or_else(|| panic!("expected {switch}=on after reopen: {reopen_writes:?}"));
        assert!(off_pos < on_pos, "{switch} must cycle off->on after reopen");
    }

    // 3. Call becomes active: on_call_active cycles all in-call switches off->on again and verifies readback.
    let log_before_active = phone.log("cset.log").len();
    bridge.on_call_active("1").unwrap();
    let active_writes = phone.log("cset.log")[log_before_active..].to_vec();
    for switch in IN_CALL_SWITCHES {
        let off_pos = active_writes
            .iter()
            .position(|line| line == &format!("{switch}=off"))
            .unwrap_or_else(|| panic!("expected {switch}=off on active: {active_writes:?}"));
        let on_pos = active_writes
            .iter()
            .rposition(|line| line == &format!("{switch}=on"))
            .unwrap_or_else(|| panic!("expected {switch}=on on active: {active_writes:?}"));
        assert!(off_pos < on_pos, "{switch} must cycle off->on on active");
        assert_eq!(phone.mixer()[switch], "on", "{switch} must read back on");
    }
    assert_eq!(phone.mixer()[PLAYBACK_MIXER], "on");

    bridge.stop_bridge("1").unwrap();
    assert_eq!(served.join().unwrap().len(), 2);
}

#[test]
fn silent_uplink_for_300ms_logs_warning_with_position_and_does_not_auto_rearm_or_cut_reply() {
    use std::sync::Arc;

    use super::agent_loop::{BufferCallAudioSink, CallAudioSink};
    use super::uplink_proof::{UplinkLevelSnapshot, UplinkLevelSource, UplinkProofSink};

    struct SilentTap;
    impl UplinkLevelSource for SilentTap {
        fn snapshot(&self, _freshness_ms: u64) -> UplinkLevelSnapshot {
            UplinkLevelSnapshot {
                frames: 20,
                recent_peak: 0,
                loud_within_ms: false,
                measured_within_ms: true,
            }
        }
    }

    let phone = Phone::new("uplink-proof-log-only", PATCHED_CARD, "b true\n");
    let bridge = Arc::new(DspCallBridge::with_binaries(
        phone.bin("amixer"),
        phone.bin("busctl"),
        phone.bin("pactl"),
    ));
    let _handle = bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
    let log_before = phone.log("cset.log").len();

    let inner = Arc::new(BufferCallAudioSink::new());
    let route_bridge = Arc::clone(&bridge);
    let sink = UplinkProofSink::new(
        "call-test-1".to_string(),
        "1".to_string(),
        16_000,
        1,
        Arc::clone(&inner) as Arc<dyn CallAudioSink>,
        Box::new(SilentTap),
        Arc::new(move || route_bridge.audio_route("1").unwrap_or_default()),
    );

    // Build one 20 ms audible frame (16 kHz mono s16le = 320 samples = 640 bytes, peak 4000).
    let mut frame = Vec::with_capacity(640);
    for _ in 0..320 {
        frame.extend_from_slice(&4000_i16.to_le_bytes());
    }

    let logs = crate::logging::capture::start();
    // 15 frames = 300 ms of audible reply while VOICE_RECORD_TX stays silent -> logs warning once.
    for _ in 0..40 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    let records = logs.records();

    let warns: Vec<&String> = records
        .iter()
        .filter(|line| line.contains("the agent's voice does not reach the line"))
        .collect();
    assert_eq!(
        warns.len(),
        1,
        "expected exactly one silent-uplink warning per route epoch, got: {records:?}"
    );
    let warn = warns[0];
    assert!(
        warn.contains("\"frames_written\":15"),
        "missing player position: {warn}"
    );
    assert!(
        warn.contains("\"call_state\":\"active\""),
        "missing call_state: {warn}"
    );
    assert!(
        warn.contains("\"speaker\":false"),
        "missing route speaker: {warn}"
    );

    // Log-only: no mixer writes (neither playback nor downlink record disturbed).
    assert_eq!(
        phone.log("cset.log").len(),
        log_before,
        "log-only silent-uplink check must not mutate mixer switches"
    );
    // Every reply frame was forwarded untouched.
    assert_eq!(inner.chunks().len(), 40);
    bridge.stop_bridge("1").unwrap();
}

#[test]
fn on_call_active_rearms_before_first_reply_frame_without_cutting_first_word() {
    use super::agent_loop::{BufferCallAudioSink, CallAudioSink};
    use super::dsp_bridge::IN_CALL_SWITCHES;
    use super::uplink_proof::{UplinkLevelSnapshot, UplinkLevelSource, UplinkProofSink};
    use crate::local::CallAudioRoute;
    use std::sync::Arc;

    struct LoudTap;
    impl UplinkLevelSource for LoudTap {
        fn snapshot(&self, _freshness_ms: u64) -> UplinkLevelSnapshot {
            UplinkLevelSnapshot {
                frames: 10,
                recent_peak: 2000,
                loud_within_ms: true,
                measured_within_ms: true,
            }
        }
    }

    let mut phone = Phone::new("first-word-intact", PATCHED_CARD, "b true\n");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let profile = phone.dir.path().join("card.profile");
    let served = VoiceOwner::serve(listener, profile, vec![Some(b"1"), Some(b"1")]);
    let mut bridge =
        DspCallBridge::with_binaries(phone.bin("amixer"), phone.bin("busctl"), phone.bin("pactl"));
    bridge.voice_socket = phone.socket.clone();

    let _handle = bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
    // Speaker switched ON while dialling, then call reaches Active -> on_call_active finishes
    // BEFORE the first reply frame is written to the sink.
    bridge.set_audio_route("1", false, true).unwrap();
    let mixer_writes_before_active = phone.log("cset.log").len();
    bridge.on_call_active("1").unwrap();
    let active_writes = phone.log("cset.log")[mixer_writes_before_active..].to_vec();
    for switch in IN_CALL_SWITCHES {
        let off_pos = active_writes
            .iter()
            .position(|line| line == &format!("{switch}=off"))
            .unwrap_or_else(|| {
                panic!("expected {switch}=off before first reply frame: {active_writes:?}")
            });
        let on_pos = active_writes
            .iter()
            .rposition(|line| line == &format!("{switch}=on"))
            .unwrap_or_else(|| {
                panic!("expected {switch}=on before first reply frame: {active_writes:?}")
            });
        assert!(
            off_pos < on_pos,
            "{switch} must cycle off->on on active before first reply frame"
        );
    }
    let mixer_writes_at_active = phone.log("cset.log").len();

    let inner = Arc::new(BufferCallAudioSink::new());
    let sink = UplinkProofSink::new(
        "call-test-2".to_string(),
        "1".to_string(),
        16_000,
        1,
        Arc::clone(&inner) as Arc<dyn CallAudioSink>,
        Box::new(LoudTap),
        Arc::new(|| CallAudioRoute {
            muted: false,
            speaker: true,
        }),
    );
    let mut first_word = Vec::with_capacity(640);
    for _ in 0..320 {
        first_word.extend_from_slice(&3500_i16.to_le_bytes());
    }
    let logs = crate::logging::capture::start();
    sink.write_16khz_pcm(&first_word).unwrap();
    let records = logs.records();
    // Zero mixer toggles happened while the first word played, and the exact first PCM frame reached the sink.
    assert_eq!(phone.log("cset.log").len(), mixer_writes_at_active);
    assert_eq!(inner.chunks(), vec![first_word]);
    assert!(
        records
            .iter()
            .any(|line| line.contains("agent uplink audio reached the line")
                && line.contains("\"frames_written\":1")
                && line.contains("\"speaker\":true")),
        "expected uplink confirmation log with player position on first word: {records:?}"
    );

    bridge.stop_bridge("1").unwrap();
    assert_eq!(served.join().unwrap().len(), 2);
}

/// Fake `arecord` for `hw:0,4` (`VOICE_RECORD_TX`) in [`Q6VoiceDriverBench`]: emits 16 kHz mono
/// s16le frames every 10 ms whose amplitude follows `hw04.loud` (`1` = audible uplink, `0` = silent).
const ARECORD_UPLINK_BENCH: &str = r#"#!/usr/bin/python3
import os, sys, time
flag = os.path.join(os.path.dirname(os.path.abspath(__file__)), "hw04.loud")
loud = (2000).to_bytes(2, "little", signed=True) * 320
quiet = b"\x00" * 640
try:
    while True:
        is_loud = False
        try:
            with open(flag, "r") as fh:
                is_loud = fh.read().strip() == "1"
        except OSError:
            pass
        sys.stdout.buffer.write(loud if is_loud else quiet)
        sys.stdout.buffer.flush()
        time.sleep(0.01)
except (BrokenPipeError, KeyboardInterrupt):
    sys.exit(0)
"#;

/// Test bench modelling our reading of call-audio patch 0004 (`q6voice.c:165-226, 338-355`) and
/// patch 0002 (`q6afe.c`) — NOT a playback of a phone recording:
/// - The modem owns the cellular voice stream (`network_gen`); the kernel attaches a passive CVS
///   control handle (`runtime->sessions[Q6VOICE_SERVICE_CVS]`) once per `hw:0,6` open.
/// - Toggling `VoiceMMode1 Incall Playback Switch` (`off -> on`) keeps the existing CVS handle
///   (`if (!cvs)` in `q6voice_path_incall_update`) and NEVER updates `attached_gen`.
/// - Only closing and reopening `hw:0,6` (`reopen_voice()` -> `q6voice_path_destroy()`) frees a
///   stale CVS handle and re-attaches `attached_gen` to `network_gen`.
/// - `VOICE_PLAYBACK_TX` (`AFE_PSEUDOPORT_TIMING_MODE_TIMER`) still drains `aplay` frames without
///   error when `attached_gen != network_gen`, while `VOICE_RECORD_TX` (`hw:0,4`) and the far end
///   hear silence.
struct Q6VoiceDriverBench {
    dir: std::path::PathBuf,
    network_gen: std::sync::atomic::AtomicU64,
    attached_gen: std::sync::atomic::AtomicU64,
    reopen_count: std::sync::atomic::AtomicUsize,
    fail_next_reopen: std::sync::atomic::AtomicBool,
    force_dead_uplink: std::sync::atomic::AtomicBool,
    reopen_delay_ms: std::sync::atomic::AtomicU64,
    reopen_block:
        std::sync::Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
    reopen_gaps_ms: std::sync::Mutex<Vec<u64>>,
    stats: std::sync::Mutex<BenchStats>,
}

#[derive(Default, Clone, Debug)]
struct BenchStats {
    total_audible_frames: usize,
    far_end_audible_frames: usize,
    first_frame_reached_far_end: Option<bool>,
    post_reset_audible_frames: usize,
    post_reset_far_end_frames: usize,
    reset_marked: bool,
    reset_at: Option<std::time::Instant>,
    recovered_after_reset_ms: Option<u64>,
}

impl Q6VoiceDriverBench {
    fn new(phone: &Phone) -> Arc<Self> {
        let arecord = phone.dir.path().join("arecord");
        std::fs::write(&arecord, ARECORD_UPLINK_BENCH).unwrap();
        std::fs::set_permissions(&arecord, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::write(phone.dir.path().join("hw04.loud"), "0").unwrap();
        Arc::new(Self {
            dir: phone.dir.path().to_path_buf(),
            network_gen: std::sync::atomic::AtomicU64::new(0),
            attached_gen: std::sync::atomic::AtomicU64::new(0),
            reopen_count: std::sync::atomic::AtomicUsize::new(0),
            fail_next_reopen: std::sync::atomic::AtomicBool::new(false),
            force_dead_uplink: std::sync::atomic::AtomicBool::new(false),
            reopen_delay_ms: std::sync::atomic::AtomicU64::new(0),
            reopen_block: std::sync::Mutex::new(None),
            reopen_gaps_ms: std::sync::Mutex::new(Vec::new()),
            stats: std::sync::Mutex::new(BenchStats::default()),
        })
    }

    fn network_reset_voice_path(&self) {
        self.network_gen.fetch_add(1, Ordering::SeqCst);
        let _ = std::fs::write(self.dir.join("hw04.loud"), "0");
        let mut stats = self.stats.lock().unwrap();
        stats.reset_marked = true;
        stats.reset_at = Some(std::time::Instant::now());
        stats.post_reset_audible_frames = 0;
        stats.post_reset_far_end_frames = 0;
        stats.recovered_after_reset_ms = None;
    }

    fn is_uplink_live(&self) -> bool {
        if self.force_dead_uplink.load(Ordering::SeqCst) {
            return false;
        }
        if self.attached_gen.load(Ordering::SeqCst) != self.network_gen.load(Ordering::SeqCst) {
            return false;
        }
        let table = std::fs::read_to_string(self.dir.join("controls.tsv")).unwrap_or_default();
        let control = |target: &str| {
            table.lines().find_map(|line| {
                let mut parts = line.split('\t');
                let name = parts.next()?;
                let _kind = parts.next()?;
                let val = parts.next()?;
                (name == target).then(|| val.to_string())
            })
        };
        control("VoiceMMode1 Incall Playback Switch").as_deref() == Some("on")
            && control(PLAYBACK_MIXER).as_deref() == Some("on")
            && control(MIC_MUX).as_deref() == Some("0")
    }

    fn serve_reopens(
        self: &Arc<Self>,
        listener: std::os::unix::net::UnixListener,
        stop: Arc<std::sync::atomic::AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        use std::io::{BufRead, Write};
        let bench = Arc::clone(self);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((client, _)) => {
                        client.set_nonblocking(false).unwrap();
                        let mut request = String::new();
                        let _ = std::io::BufReader::new(&client).read_line(&mut request);
                        if !request.starts_with("reopen ") {
                            let _ = (&client).write_all(b"0");
                            continue;
                        }
                        if bench.fail_next_reopen.swap(false, Ordering::SeqCst) {
                            bench.reopen_count.fetch_add(1, Ordering::SeqCst);
                            let _ = (&client).write_all(b"0");
                            continue;
                        }
                        let started = std::time::Instant::now();
                        if let Some((entered, release)) = bench.reopen_block.lock().unwrap().take()
                        {
                            let _ = entered.send(());
                            let _ = release.recv_timeout(std::time::Duration::from_secs(10));
                        }
                        let delay_ms = bench.reopen_delay_ms.load(Ordering::SeqCst);
                        if delay_ms > 0 {
                            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                        }
                        // Closing and reopening hw:0,6 frees the stale CVS handle (q6voice_path_destroy)
                        // and attaches to the network's current voice session generation.
                        let gen = bench.network_gen.load(Ordering::SeqCst);
                        bench.attached_gen.store(gen, Ordering::SeqCst);
                        bench.reopen_count.fetch_add(1, Ordering::SeqCst);
                        bench
                            .reopen_gaps_ms
                            .lock()
                            .unwrap()
                            .push(started.elapsed().as_millis() as u64);
                        let _ = (&client).write_all(b"1");
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        })
    }

    fn sink(
        self: &Arc<Self>,
        inner: Arc<super::agent_loop::BufferCallAudioSink>,
    ) -> Arc<dyn super::agent_loop::CallAudioSink> {
        Arc::new(BenchUplinkSink {
            bench: Arc::clone(self),
            inner,
        })
    }

    fn stats(&self) -> BenchStats {
        self.stats.lock().unwrap().clone()
    }
}

struct BenchUplinkSink {
    bench: Arc<Q6VoiceDriverBench>,
    inner: Arc<super::agent_loop::BufferCallAudioSink>,
}

impl super::agent_loop::CallAudioSink for BenchUplinkSink {
    fn write_16khz_pcm(&self, pcm_16khz_s16le: &[u8]) -> Result<(), DaemonError> {
        self.inner.write_16khz_pcm(pcm_16khz_s16le)?;
        let peak = pcm_16khz_s16le
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b).unsigned_abs())
            .max()
            .unwrap_or(0);
        if peak < 200 {
            return Ok(());
        }
        let live = self.bench.is_uplink_live();
        let _ = std::fs::write(
            self.bench.dir.join("hw04.loud"),
            if live { "1" } else { "0" },
        );
        let mut stats = self.bench.stats.lock().unwrap();
        stats.total_audible_frames += 1;
        if stats.first_frame_reached_far_end.is_none() {
            stats.first_frame_reached_far_end = Some(live);
        }
        if live {
            stats.far_end_audible_frames += 1;
        }
        if stats.reset_marked {
            stats.post_reset_audible_frames += 1;
            if live {
                stats.post_reset_far_end_frames += 1;
                if stats.recovered_after_reset_ms.is_none() {
                    if let Some(at) = stats.reset_at {
                        stats.recovered_after_reset_ms = Some(at.elapsed().as_millis() as u64);
                    }
                }
            }
        }
        Ok(())
    }

    fn stop_playback(&self) -> Result<(), DaemonError> {
        let _ = std::fs::write(self.bench.dir.join("hw04.loud"), "0");
        self.inner.stop_playback()
    }

    fn silence_line(&self) -> Result<(), DaemonError> {
        let _ = std::fs::write(self.bench.dir.join("hw04.loud"), "0");
        self.inner.silence_line()
    }

    fn finish_turn_playback(&self) -> Result<(), DaemonError> {
        let _ = std::fs::write(self.bench.dir.join("hw04.loud"), "0");
        self.inner.finish_turn_playback()
    }

    fn warm_playback(&self) -> Result<(), DaemonError> {
        self.inner.warm_playback()
    }

    fn reset_finished_playback(&self) -> Result<(), DaemonError> {
        self.inner.reset_finished_playback()
    }

    fn underrun_count(&self) -> u64 {
        self.inner.underrun_count()
    }

    fn spawn_count(&self) -> u64 {
        self.inner.spawn_count()
    }
}

fn bench_binding(opening: Option<&str>) -> agent_book::AgentBinding {
    agent_book::AgentBinding {
        owner_id: "owner-1".into(),
        live_voice: Default::default(),
        session_id: "room-1".into(),
        agent_id: "agent-1".into(),
        instruction: "Take a message.".into(),
        opening: opening.map(str::to_owned),
        context: Default::default(),
        system_prompt_additions: None,
    }
}

fn bench_agent_bridge(phone: &Phone) -> DspCallBridge {
    let mut bridge = agent_bridge(phone);
    bridge.players = AlsaCallBridge::with_binaries(phone.bin("arecord"), phone.bin("aplay"))
        .with_sound_service_player(phone.bin("pacat"));
    bridge
}

/// Row 2563 (fault A): speaker is switched ON before pick-up; at pick-up the network sets up the
/// voice path once more (modelling our reading of `0004 q6voice.c`, not a phone recording).
/// Must fail on 326033dd6463 (no post-pickup action) AND on J1b c411232b6cf8 (switch cycle alone
/// does not free a stale CVS handle), and pass when `on_call_active` reopens `hw:0,6` and re-arms
/// in-call switches before the first reply frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2563_speaker_before_pickup_network_reset_at_pickup_reaches_far_end() {
    let mut phone = phone_with_two_outputs("r2563-reset-at-pickup");
    let before = phone.mixer();
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let bench = Q6VoiceDriverBench::new(&phone);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = bench.serve_reopens(listener, Arc::clone(&stop));

    let bridge = Arc::new(bench_agent_bridge(&phone));
    let service = CallService::with_test_bridge(
        phone.dir.path().join("calls"),
        Arc::new(LoopbackCallBridge::new()),
        bridge.clone(),
    );
    let (modem, _) = service.test_parts();
    service
        .test_voice()
        .set_sink_override(bench.sink(service.test_voice().sink.clone()));
    service.watch_modem().await;

    let PlaceOutcome::Placed(placed) = service
        .place_for_agent("+14155550199", bench_binding(None), person())
        .await
        .unwrap()
    else {
        panic!("expected placed outgoing call");
    };
    let id = placed.call_id;
    let dialled = modem.list_calls("0").await.unwrap().remove(0);

    // Speaker pressed ON while dialling (before pick-up).
    service.set_audio_route(&id, false, true).await.unwrap();
    assert_eq!(bench.reopen_count.load(Ordering::SeqCst), 1);

    // Network sets up a fresh voice session at pick-up (rendering the pre-pickup CVS handle stale).
    bench.network_reset_voice_path();
    modem.remote_answer("0", &dialled.id).unwrap();
    service.reconcile(600).await.unwrap();

    let voice = service.test_voice();
    let conversation = service.conversation(&id).unwrap();
    wait_until("disclosure finished", || {
        !voice.spoken().is_empty() && !conversation.is_agent_speaking()
    });

    let stats = bench.stats();
    assert_eq!(
        stats.first_frame_reached_far_end,
        Some(true),
        "first word must reach far end without cut (stats={stats:?}, reopens={})",
        bench.reopen_count.load(Ordering::SeqCst)
    );
    assert!(
        stats.far_end_audible_frames >= 15,
        "expected far end to hear disclosure after pick-up reopen, got {stats:?}"
    );
    assert!(
        bench.reopen_count.load(Ordering::SeqCst) >= 2,
        "expected post-pickup reopen_voice() after pre-pickup speaker change"
    );

    service.hangup(&id, person()).await.unwrap();
    stop.store(true, Ordering::Release);
    server.join().unwrap();
    assert_eq!(phone.mixer(), before);
}

/// Row 2563 (fault B): speaker is switched ON before pick-up; up to 500 ms AFTER pick-up the
/// network sets up the voice path once more while written sound stops going out (modelling our
/// reading of `0004 q6voice.c`, not a phone recording). Must fail on 326033dd6463 and J1b
/// c411232b6cf8, and pass once the closed loop reopens `hw:0,6` after 0.3 s of silent `hw:0,4`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2563_network_reset_after_pickup_within_500ms_recovers_uplink() {
    let mut phone = phone_with_two_outputs("r2563-reset-post-pickup");
    let before = phone.mixer();
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let bench = Q6VoiceDriverBench::new(&phone);
    bench.reopen_delay_ms.store(30, Ordering::SeqCst);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = bench.serve_reopens(listener, Arc::clone(&stop));

    let bridge = Arc::new(bench_agent_bridge(&phone));
    let service = CallService::with_test_bridge(
        phone.dir.path().join("calls"),
        Arc::new(LoopbackCallBridge::new()),
        bridge.clone(),
    );
    let (modem, _) = service.test_parts();
    service
        .test_voice()
        .set_sink_override(bench.sink(service.test_voice().sink.clone()));
    service.watch_modem().await;

    let logs = crate::logging::capture::start();
    let PlaceOutcome::Placed(placed) = service
        .place_for_agent("+14155550199", bench_binding(None), person())
        .await
        .unwrap()
    else {
        panic!("expected placed outgoing call");
    };
    let id = placed.call_id;
    let dialled = modem.list_calls("0").await.unwrap().remove(0);

    service.set_audio_route(&id, false, true).await.unwrap();
    modem.remote_answer("0", &dialled.id).unwrap();
    service.reconcile(600).await.unwrap();

    let voice = service.test_voice();
    let conversation = service.conversation(&id).unwrap();
    wait_until("disclosure finished", || {
        !voice.spoken().is_empty() && !conversation.is_agent_speaking()
    });

    // Within 500 ms after pick-up, the network sets up the voice path once more -> uplink goes silent.
    tokio::time::sleep(std::time::Duration::from_millis(180)).await;
    let reopens_before_reset = bench.reopen_count.load(Ordering::SeqCst);
    bench.network_reset_voice_path();
    // Let hw:0,4 freshness window clear so UplinkLevelTap reflects the post-reset silence.
    tokio::time::sleep(std::time::Duration::from_millis(160)).await;

    voice.caller_says("Hello?");
    assert!(matches!(
        conversation.speak("", true).await.0,
        agent_call::Heard::Reply(_)
    ));
    let (_, taken) = conversation
        .speak(
            "Sentence one checks the line. Sentence two keeps talking. Sentence three confirms recovery. Sentence four finishes clearly.",
            false,
        )
        .await;
    assert!(taken > 0);
    wait_until("reply finished", || !conversation.is_agent_speaking());

    let stats = bench.stats();
    let records = logs.records();
    let reopen_logs: Vec<&String> = records
        .iter()
        .filter(|line| line.starts_with("calls.audio reopened voice path after silent uplink "))
        .collect();
    assert!(
        !reopen_logs.is_empty() && reopen_logs[0].contains("\"gap_ms\":"),
        "expected measured gap_ms log after closed-loop reopen, got: {records:?}"
    );
    eprintln!(
        "ROW2563_MEASURED_GAP reopen_gaps_ms={:?} recovered_after_reset_ms={:?} reopen_log={}",
        bench.reopen_gaps_ms.lock().unwrap(),
        stats.recovered_after_reset_ms,
        reopen_logs[0]
    );
    assert!(
        bench.reopen_count.load(Ordering::SeqCst) > reopens_before_reset,
        "closed loop must reopen voice path after 0.3 s silent hw:0,4 (stats={stats:?})"
    );
    assert!(
        stats.post_reset_far_end_frames >= 15,
        "far end must hear agent again after closed-loop reopen (stats={stats:?})"
    );

    service.hangup(&id, person()).await.unwrap();
    stop.store(true, Ordering::Release);
    server.join().unwrap();
    assert_eq!(phone.mixer(), before);
}

/// Row 2563 controls: speaker OFF, speaker pressed AFTER pick-up, and pre-pickup speaker ON when
/// the network does not set up the voice path again (American test line) must stay green on
/// 326033dd6463, J1b c411232b6cf8, and the repaired branch.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2563_controls_speaker_off_speaker_after_pickup_and_no_reset_stay_green() {
    for case in ["speaker_off", "speaker_after_pickup", "pre_pickup_no_reset"] {
        let mut phone = phone_with_two_outputs(&format!("r2563-ctrl-{case}"));
        let before = phone.mixer();
        let (owner, listener) = VoiceOwner::bind(&phone);
        phone.socket = Some(owner.path.clone());
        let bench = Q6VoiceDriverBench::new(&phone);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = bench.serve_reopens(listener, Arc::clone(&stop));

        let bridge = Arc::new(bench_agent_bridge(&phone));
        let service = CallService::with_test_bridge(
            phone.dir.path().join("calls"),
            Arc::new(LoopbackCallBridge::new()),
            bridge.clone(),
        );
        let (modem, _) = service.test_parts();
        service
            .test_voice()
            .set_sink_override(bench.sink(service.test_voice().sink.clone()));
        service.watch_modem().await;

        let PlaceOutcome::Placed(placed) = service
            .place_for_agent("+14155550199", bench_binding(None), person())
            .await
            .unwrap()
        else {
            panic!("{case}: expected placed outgoing call");
        };
        let id = placed.call_id;
        let dialled = modem.list_calls("0").await.unwrap().remove(0);

        if case == "pre_pickup_no_reset" {
            service.set_audio_route(&id, false, true).await.unwrap();
        }
        modem.remote_answer("0", &dialled.id).unwrap();
        service.reconcile(600).await.unwrap();

        let voice = service.test_voice();
        let conversation = service.conversation(&id).unwrap();
        wait_until(&format!("{case}: disclosure finished"), || {
            !voice.spoken().is_empty() && !conversation.is_agent_speaking()
        });

        let stats = bench.stats();
        assert_eq!(
            stats.first_frame_reached_far_end,
            Some(true),
            "{case}: first frame must reach far end, got {stats:?}"
        );
        assert!(
            stats.far_end_audible_frames >= 15,
            "{case}: disclosure must reach far end, got {stats:?}"
        );

        if case == "speaker_after_pickup" {
            let before_press = stats.far_end_audible_frames;
            service.set_audio_route(&id, false, true).await.unwrap();
            voice.caller_says("Can you hear me?");
            assert!(matches!(
                conversation.speak("", true).await.0,
                agent_call::Heard::Reply(_)
            ));
            let (_, taken) = conversation
                .speak("Yes, loud and clear on speaker.", false)
                .await;
            assert!(taken > 0);
            wait_until("after-pickup reply finished", || {
                !conversation.is_agent_speaking()
            });
            let after_stats = bench.stats();
            assert!(
                after_stats.far_end_audible_frames >= before_press + 15,
                "{case}: expected loud far end after post-pickup speaker press, got {after_stats:?}"
            );
        }

        service.hangup(&id, person()).await.unwrap();
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        assert_eq!(phone.mixer(), before, "{case}");
    }
}

/// Row 2563 (2b): when `hw:0,4` stays silent despite reopening, closed-loop recovery stops after
/// `MAX_UPLINK_RECOVERY_ATTEMPTS` (no endless loop), logs one clear `"the other side cannot hear"`
/// line, and records that state on the call conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2563_bounded_closed_loop_exhaustion_sets_other_side_cannot_hear_without_endless_loop()
{
    use super::uplink_proof::{MAX_UPLINK_RECOVERY_ATTEMPTS, OTHER_SIDE_CANNOT_HEAR};

    let mut phone = phone_with_two_outputs("r2563-bounded-dead");
    let before = phone.mixer();
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let bench = Q6VoiceDriverBench::new(&phone);
    bench.force_dead_uplink.store(true, Ordering::SeqCst);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = bench.serve_reopens(listener, Arc::clone(&stop));

    let bridge = Arc::new(bench_agent_bridge(&phone));
    let service = CallService::with_test_bridge(
        phone.dir.path().join("calls"),
        Arc::new(LoopbackCallBridge::new()),
        bridge.clone(),
    );
    let (modem, _) = service.test_parts();
    service
        .test_voice()
        .set_sink_override(bench.sink(service.test_voice().sink.clone()));
    service.watch_modem().await;

    let logs = crate::logging::capture::start();
    let PlaceOutcome::Placed(placed) = service
        .place_for_agent(
            "+14155550199",
            bench_binding(Some(
                "First check sentence. Second check sentence. Third check sentence. Fourth check sentence. Fifth check sentence. Sixth check sentence.",
            )),
            person(),
        )
        .await
        .unwrap()
    else {
        panic!("expected placed outgoing call");
    };
    let id = placed.call_id;
    let dialled = modem.list_calls("0").await.unwrap().remove(0);

    modem.remote_answer("0", &dialled.id).unwrap();
    service.reconcile(600).await.unwrap();

    let voice = service.test_voice();
    let conversation = service.conversation(&id).unwrap();
    wait_until("disclosure finished", || {
        !voice.spoken().is_empty() && !conversation.is_agent_speaking()
    });
    // Speak one more turn to verify no endless retries after the bound is hit.
    voice.caller_says("Still there?");
    assert!(matches!(
        conversation.speak("", true).await.0,
        agent_call::Heard::Reply(_)
    ));
    let (_, taken) = conversation
        .speak(
            "Extra sentence one. Extra sentence two. Extra sentence three. Extra sentence four.",
            false,
        )
        .await;
    assert!(taken > 0);
    wait_until("second reply finished", || {
        !conversation.is_agent_speaking()
    });

    assert_eq!(
        bench.reopen_count.load(Ordering::SeqCst),
        MAX_UPLINK_RECOVERY_ATTEMPTS as usize,
        "closed-loop recovery must stop strictly at MAX_UPLINK_RECOVERY_ATTEMPTS"
    );
    assert!(
        conversation.is_uplink_silent(),
        "conversation must record the silent-uplink state"
    );
    let notes: Vec<String> = conversation
        .lines_after(0)
        .into_iter()
        .filter(|line| line.speaker == crate::local::CallTranscriptSpeaker::Note)
        .map(|line| line.text)
        .collect();
    assert_eq!(
        notes
            .iter()
            .filter(|note| note.as_str() == OTHER_SIDE_CANNOT_HEAR)
            .count(),
        1,
        "expected exactly one '{OTHER_SIDE_CANNOT_HEAR}' state note, got {notes:?}"
    );
    let records = logs.records();
    let dead_logs: Vec<&String> = records
        .iter()
        .filter(|line| line.starts_with(&format!("calls.audio {OTHER_SIDE_CANNOT_HEAR} ")))
        .collect();
    assert_eq!(
        dead_logs.len(),
        1,
        "expected exactly one '{OTHER_SIDE_CANNOT_HEAR}' warning log, got {dead_logs:?}"
    );

    service.hangup(&id, person()).await.unwrap();
    stop.store(true, Ordering::Release);
    server.join().unwrap();
    assert_eq!(phone.mixer(), before);
}

/// Row 2563 (2d): hang-up returns immediately and restores mixer state cleanly even when pressed
/// right in the middle of (a) `on_call_active`'s pick-up reopen or (b) closed-loop reopen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2563_hangup_works_immediately_during_pickup_reopen_and_closed_loop_reopen() {
    for stage in ["pickup_reopen", "closed_loop_reopen"] {
        let mut phone = phone_with_two_outputs(&format!("r2563-hangup-{stage}"));
        let before = phone.mixer();
        let (owner, listener) = VoiceOwner::bind(&phone);
        phone.socket = Some(owner.path.clone());
        let bench = Q6VoiceDriverBench::new(&phone);
        if stage == "closed_loop_reopen" {
            bench.force_dead_uplink.store(true, Ordering::SeqCst);
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = bench.serve_reopens(listener, Arc::clone(&stop));

        let bridge = Arc::new(bench_agent_bridge(&phone));
        let service = CallService::with_test_bridge(
            phone.dir.path().join("calls"),
            Arc::new(LoopbackCallBridge::new()),
            bridge.clone(),
        );
        let (modem, _) = service.test_parts();
        service
            .test_voice()
            .set_sink_override(bench.sink(service.test_voice().sink.clone()));
        service.watch_modem().await;

        let PlaceOutcome::Placed(placed) = service
            .place_for_agent(
                "+14155550199",
                bench_binding(Some(
                    "Sentence one for hangup test. Sentence two for hangup test. Sentence three for hangup test.",
                )),
                person(),
            )
            .await
            .unwrap()
        else {
            panic!("{stage}: expected placed outgoing call");
        };
        let id = placed.call_id;
        let dialled = modem.list_calls("0").await.unwrap().remove(0);

        if stage == "pickup_reopen" {
            service.set_audio_route(&id, false, true).await.unwrap();
        }

        // Arm a deterministic barrier inside VoiceOwner so we know reopen_voice() is mid-flight.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *bench.reopen_block.lock().unwrap() = Some((entered_tx, release_rx));

        modem.remote_answer("0", &dialled.id).unwrap();
        let reconcile_service = Arc::clone(&service);
        let reconcile_task = tokio::spawn(async move { reconcile_service.reconcile(600).await });

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("{stage}: reopen_voice() did not enter barrier"));

        // Press hang-up while reopen_voice() is blocked mid-flight: must return immediately!
        let hangup_started = std::time::Instant::now();
        let ended = service.hangup(&id, person()).await.unwrap();
        let hangup_ms = hangup_started.elapsed().as_millis();
        assert!(
            matches!(
                ended.state,
                crate::local::CallState::Ended {
                    reason: crate::local::CallEndReason::HungUp
                }
            ),
            "{stage}: expected HungUp state, got {:?}",
            ended.state
        );
        assert!(
            hangup_ms < 500,
            "{stage}: hang-up blocked for {hangup_ms} ms while reopen_voice() was in flight"
        );

        // Release the blocked reopen and verify clean teardown restores every mixer control.
        let _ = release_tx.send(());
        let _ = reconcile_task.await.unwrap();
        service.audio_settled().await;
        wait_until(&format!("{stage}: mixer restored"), || {
            phone.mixer() == before
        });
        stop.store(true, Ordering::Release);
        server.join().unwrap();
        assert_eq!(phone.mixer(), before, "{stage}: mixer not restored");
    }
}

/// Row 2563 (#4735 review P2): playback frame writes read `DspCallBridge::audio_route` on every
/// 20 ms frame and must NEVER block on `recover_silent_uplink`'s delayed `reopen_voice()` I/O.
#[test]
fn row_2563_playback_frame_write_does_not_block_on_delayed_recovery_reopen() {
    use super::uplink_proof::{
        UplinkLevelSnapshot, UplinkLevelSource, UplinkProofSink, UplinkRecoverFn,
        MAX_UPLINK_RECOVERY_ATTEMPTS,
    };
    use crate::local::CallAudioRoute;

    struct AlwaysSilentTap;
    impl UplinkLevelSource for AlwaysSilentTap {
        fn snapshot(&self, _freshness_ms: u64) -> UplinkLevelSnapshot {
            UplinkLevelSnapshot {
                frames: 10,
                recent_peak: 0,
                loud_within_ms: false,
                measured_within_ms: true,
            }
        }
    }

    let mut phone = phone_with_two_outputs("r2563-p2-nonblock");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let bench = Q6VoiceDriverBench::new(&phone);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = bench.serve_reopens(listener, Arc::clone(&stop));

    let bridge = Arc::new(bench_agent_bridge(&phone));
    bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
    bridge.set_audio_route("1", false, true).unwrap();
    bridge.on_call_active("1").unwrap();

    // Arm a deterministic barrier inside VoiceOwner so recover_silent_uplink() stays blocked inside
    // reopen_voice() until we release it.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    *bench.reopen_block.lock().unwrap() = Some((entered_tx, release_rx));

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let recover_bridge = Arc::clone(&bridge);
    let recover: UplinkRecoverFn = Arc::new(move |_attempt, on_done| {
        let bridge = Arc::clone(&recover_bridge);
        let done_tx = done_tx.clone();
        std::thread::spawn(move || {
            let started = std::time::Instant::now();
            let reopened = bridge.recover_silent_uplink("1").unwrap_or(false);
            let gap_ms = started.elapsed().as_millis() as u64;
            on_done(reopened, gap_ms);
            let _ = done_tx.send(reopened);
        });
    });

    let inner = Arc::new(BufferCallAudioSink::new());
    let route_bridge = Arc::clone(&bridge);
    let sink = Arc::new(
        UplinkProofSink::new(
            "call-p2-nonblock".to_string(),
            "1".to_string(),
            16_000,
            1,
            Arc::clone(&inner) as Arc<dyn CallAudioSink>,
            Box::new(AlwaysSilentTap),
            Arc::new(move || route_bridge.audio_route("1").unwrap_or_default()),
        )
        .with_recovery(
            MAX_UPLINK_RECOVERY_ATTEMPTS,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recover,
            Arc::new(|_| {}),
        ),
    );

    let mut frame = Vec::with_capacity(640);
    for _ in 0..320 {
        frame.extend_from_slice(&3500_i16.to_le_bytes());
    }
    // 15 x 20 ms = 300 ms triggers bounded closed-loop recovery asynchronously.
    for _ in 0..15 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("recover_silent_uplink() did not enter reopen_voice() barrier");

    // While recover_silent_uplink() is STILL blocked inside reopen_voice(), the very next playback
    // frame write must complete immediately without waiting for recovery to be released.
    let (write_tx, write_rx) = std::sync::mpsc::channel();
    let next_sink = Arc::clone(&sink);
    let next_frame = frame.clone();
    let writer = std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let res = next_sink.write_16khz_pcm(&next_frame);
        let _ = write_tx.send((res, started.elapsed()));
    });

    let before_release = write_rx.recv_timeout(std::time::Duration::from_millis(250));

    // Always release the reopen barrier before asserting so failure never leaks a blocked thread.
    let _ = release_tx.send(());
    writer.join().unwrap();
    let recovered = done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("recovery thread did not finish after barrier release");

    let (write_res, elapsed) = before_release
        .expect("next playback frame write blocked on delayed recover_silent_uplink() reopen");
    write_res.unwrap();
    assert!(
        elapsed < std::time::Duration::from_millis(100),
        "next playback frame write took {elapsed:?} while recovery was blocked (must stay well below 240 ms pacer lead)"
    );
    assert!(recovered, "recovery should succeed after reopen release");
    assert_eq!(inner.chunks().len(), 16);
    assert_eq!(
        bridge.audio_route("1"),
        Some(CallAudioRoute {
            muted: false,
            speaker: true,
        })
    );

    bridge.stop_bridge("1").unwrap();
    stop.store(true, Ordering::Release);
    server.join().unwrap();
}

/// Row 2563 (#4735 Fix A): if `reopen_voice()` fails at pick-up (`on_call_active`), the error
/// must be logged with its cause, `rearm_in_call_switches` and `PLAYBACK_MIXER=on` must STILL run,
/// and the closed loop (`UplinkProofSink`) must still get its turn to recover the uplink.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2563_on_call_active_reopen_failure_still_rearms_switches_and_runs_closed_loop() {
    use super::dsp_bridge::IN_CALL_SWITCHES;

    // Part 1: direct `on_call_active` when `reopen_voice()` fails ("0").
    {
        let mut phone = phone_with_two_outputs("r2563-reopen-fail-direct");
        let (owner, listener) = VoiceOwner::bind(&phone);
        phone.socket = Some(owner.path.clone());
        let profile = phone.dir.path().join("card.profile");
        // Reopen 1 (pre-pickup speaker ON) succeeds; reopen 2 (pick-up) fails.
        let served = VoiceOwner::serve(listener, profile, vec![Some(b"1"), Some(b"0")]);
        let bridge = bench_agent_bridge(&phone);
        bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
        bridge.set_audio_route("1", false, true).unwrap();

        let writes_before = phone.log("cset.log").len();
        let logs = crate::logging::capture::start();
        let err = bridge
            .on_call_active("1")
            .expect_err("failed reopen_voice() at pick-up must report its error");
        let records = logs.records();
        let active_writes = phone.log("cset.log")[writes_before..].to_vec();

        assert!(
            err.to_string().contains("voice paths"),
            "expected reopen error cause, got: {err}"
        );
        for switch in IN_CALL_SWITCHES {
            let off_pos = active_writes
                .iter()
                .position(|line| line == &format!("{switch}=off"))
                .unwrap_or_else(|| {
                    panic!(
                        "expected {switch}=off even when reopen_voice() fails: {active_writes:?}"
                    )
                });
            let on_pos = active_writes
                .iter()
                .rposition(|line| line == &format!("{switch}=on"))
                .unwrap_or_else(|| {
                    panic!("expected {switch}=on even when reopen_voice() fails: {active_writes:?}")
                });
            assert!(
                off_pos < on_pos,
                "{switch} must cycle off->on even when reopen_voice() fails"
            );
        }
        assert!(
            active_writes
                .iter()
                .any(|line| line == &format!("{PLAYBACK_MIXER}=on")),
            "expected {PLAYBACK_MIXER}=on even when reopen_voice() fails: {active_writes:?}"
        );
        assert!(
            records.iter().any(|line| {
                line.contains(
                    "voice path reopen at pick-up failed; continuing with in-call switch re-arm",
                ) && line.contains("voice paths")
            }),
            "expected pick-up reopen failure warning with cause: {records:?}"
        );

        bridge.stop_bridge("1").unwrap();
        assert_eq!(served.join().unwrap().len(), 2);
    }

    // Part 2: end-to-end `CallService` flow — pick-up reopen fails once, switches still re-arm,
    // failure is logged with cause, and closed-loop recovery still gets its turn and recovers.
    let mut phone = phone_with_two_outputs("r2563-reopen-fail-e2e");
    let before = phone.mixer();
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let bench = Q6VoiceDriverBench::new(&phone);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = bench.serve_reopens(listener, Arc::clone(&stop));

    let bridge = Arc::new(bench_agent_bridge(&phone));
    let service = CallService::with_test_bridge(
        phone.dir.path().join("calls"),
        Arc::new(LoopbackCallBridge::new()),
        bridge.clone(),
    );
    let (modem, _) = service.test_parts();
    service
        .test_voice()
        .set_sink_override(bench.sink(service.test_voice().sink.clone()));
    service.watch_modem().await;

    let logs = crate::logging::capture::start();
    let PlaceOutcome::Placed(placed) = service
        .place_for_agent(
            "+14155550199",
            bench_binding(Some(
                "Sentence one tests recovery. Sentence two keeps talking. Sentence three confirms the line.",
            )),
            person(),
        )
        .await
        .unwrap()
    else {
        panic!("expected placed outgoing call");
    };
    let id = placed.call_id;
    let dialled = modem.list_calls("0").await.unwrap().remove(0);

    service.set_audio_route(&id, false, true).await.unwrap();
    assert_eq!(bench.reopen_count.load(Ordering::SeqCst), 1);

    bench.network_reset_voice_path();
    bench.fail_next_reopen.store(true, Ordering::SeqCst);
    modem.remote_answer("0", &dialled.id).unwrap();
    service.reconcile(600).await.unwrap();

    let voice = service.test_voice();
    let conversation = service.conversation(&id).unwrap();
    wait_until("disclosure finished", || {
        !voice.spoken().is_empty() && !conversation.is_agent_speaking()
    });

    let records = logs.records();
    let stats = bench.stats();
    assert!(
        records.iter().any(|line| {
            line.contains(
                "voice path reopen at pick-up failed; continuing with in-call switch re-arm",
            )
        }),
        "expected pick-up reopen failure log: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|line| line.contains("in-call audio re-arm before first reply failed")),
        "expected open_parts failure log with cause: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|line| line.contains("reopened voice path after silent uplink")),
        "expected closed-loop recovery to still run after pick-up reopen failed: {records:?}"
    );
    assert!(
        stats.far_end_audible_frames >= 10,
        "expected far end to hear audio after closed-loop recovery, got {stats:?}"
    );
    assert!(
        bench.reopen_count.load(Ordering::SeqCst) >= 3,
        "expected pre-pickup (1) + failed pickup (2) + closed-loop recovery (3) reopens, got {}",
        bench.reopen_count.load(Ordering::SeqCst)
    );

    service.hangup(&id, person()).await.unwrap();
    stop.store(true, Ordering::Release);
    server.join().unwrap();
    assert_eq!(phone.mixer(), before);
}

/// Row 2563 (#4735 Fix B): while the voice chip does not answer `reopen_voice()` (both at pick-up
/// and during closed-loop recovery), BOTH "take over" and "hang up" must return well under 1 s
/// instead of waiting for `reopen_voice()` / `REOPEN_LIMIT`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_2563_take_over_and_hangup_do_not_block_when_chip_unresponsive() {
    for stage in ["pickup_reopen", "closed_loop_reopen"] {
        let mut phone = phone_with_two_outputs(&format!("r2563-takeover-{stage}"));
        let before = phone.mixer();
        let (owner, listener) = VoiceOwner::bind(&phone);
        phone.socket = Some(owner.path.clone());
        let bench = Q6VoiceDriverBench::new(&phone);
        if stage == "closed_loop_reopen" {
            bench.force_dead_uplink.store(true, Ordering::SeqCst);
        }
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = bench.serve_reopens(listener, Arc::clone(&stop));

        let bridge = Arc::new(bench_agent_bridge(&phone));
        let service = CallService::with_test_bridge(
            phone.dir.path().join("calls"),
            Arc::new(LoopbackCallBridge::new()),
            bridge.clone(),
        );
        let (modem, _) = service.test_parts();
        service
            .test_voice()
            .set_sink_override(bench.sink(service.test_voice().sink.clone()));
        service.watch_modem().await;

        let PlaceOutcome::Placed(placed) = service
            .place_for_agent(
                "+14155550199",
                bench_binding(Some(
                    "Sentence one for take-over test. Sentence two for take-over test. Sentence three for take-over test.",
                )),
                person(),
            )
            .await
            .unwrap()
        else {
            panic!("{stage}: expected placed outgoing call");
        };
        let id = placed.call_id;
        let dialled = modem.list_calls("0").await.unwrap().remove(0);

        if stage == "pickup_reopen" {
            service.set_audio_route(&id, false, true).await.unwrap();
        }

        // Arm a deterministic barrier inside VoiceOwner simulating an unresponsive chip.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        *bench.reopen_block.lock().unwrap() = Some((entered_tx, release_rx));

        modem.remote_answer("0", &dialled.id).unwrap();
        let reconcile_service = Arc::clone(&service);
        let reconcile_task = tokio::spawn(async move { reconcile_service.reconcile(600).await });

        entered_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("{stage}: reopen_voice() did not enter barrier"));

        // Safety watchdog releases the barrier after 1.6 s so a blocking regression finishes with
        // an exact measured >1.5 s latency instead of stalling the test binary.
        let watchdog_fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watchdog_flag = Arc::clone(&watchdog_fired);
        let (watch_tx, watch_rx) = std::sync::mpsc::channel();
        let watchdog_release = release_tx.clone();
        let watchdog = std::thread::spawn(move || {
            if watch_rx
                .recv_timeout(std::time::Duration::from_millis(1600))
                .is_err()
            {
                watchdog_flag.store(true, Ordering::SeqCst);
                let _ = watchdog_release.send(());
            }
        });

        let take_over_started = std::time::Instant::now();
        let taken = service.take_over(&id, person()).await.unwrap();
        let take_over_ms = take_over_started.elapsed().as_millis();
        let mic_after_take_over = phone.mixer().get(MIC_MUX).cloned();

        let hangup_started = std::time::Instant::now();
        let ended = service.hangup(&id, person()).await.unwrap();
        let hangup_ms = hangup_started.elapsed().as_millis();

        let _ = watch_tx.send(());
        let _ = release_tx.send(());
        let _ = watchdog.join();
        let _ = reconcile_task.await.unwrap();
        service.audio_settled().await;
        wait_until(&format!("{stage}: mixer restored"), || {
            phone.mixer() == before
        });
        stop.store(true, Ordering::Release);
        server.join().unwrap();

        eprintln!(
            "row_2563 unresponsive-chip timing [{stage}]: take_over_ms={take_over_ms} hangup_ms={hangup_ms} watchdog_fired={}",
            watchdog_fired.load(Ordering::SeqCst)
        );
        assert!(
            matches!(taken.handler, crate::local::CallHandler::Person),
            "{stage}: expected Person handler after take_over, got {:?}",
            taken.handler
        );
        assert_eq!(
            mic_after_take_over.as_deref(),
            before.get(MIC_MUX).map(String::as_str),
            "{stage}: handset microphone must be restored immediately after take_over (must not stay ZERO)"
        );
        assert!(
            matches!(
                ended.state,
                crate::local::CallState::Ended {
                    reason: crate::local::CallEndReason::HungUp
                }
            ),
            "{stage}: expected HungUp state, got {:?}",
            ended.state
        );
        assert!(
            take_over_ms < 500,
            "{stage}: take_over blocked for {take_over_ms} ms while chip was unresponsive (must stay under 1000 ms)"
        );
        assert!(
            hangup_ms < 500,
            "{stage}: hangup blocked for {hangup_ms} ms while chip was unresponsive (must stay under 1000 ms)"
        );
        assert_eq!(phone.mixer(), before, "{stage}: mixer not restored");
    }
}

/// Row 2563 (M1a): when the uplink level recorder exits immediately with 0 frames (e.g. `hw:0,4`
/// busy / `EBUSY`), missing measurement must NEVER be treated as measured silence: zero voice-path
/// reopens, zero `"the other side cannot hear"` alerts, and the recorder's stderr is logged once.
#[test]
fn row_2563_dead_uplink_reader_immediate_exit_logs_stderr_once_and_never_false_alarms() {
    use super::agent_loop::{BufferCallAudioSink, CallAudioSink};
    use super::uplink_proof::{
        UplinkProofSink, UplinkRecoverFn, MAX_UPLINK_RECOVERY_ATTEMPTS, UPLINK_AUDIBLE_PEAK,
    };
    use crate::local::CallAudioRoute;

    let temp = TestTempDir::new("r2563-dead-reader-ebusy");
    let fake_arecord = temp.path().join("arecord");
    let launches = temp.path().join("launches.txt");
    std::fs::write(
        &fake_arecord,
        format!(
            "#!/usr/bin/python3\nimport sys\nwith open({:?}, 'a') as f: f.write('1\\n')\n\
             sys.stderr.write('arecord: main:852: audio open error: Device or resource busy\\n')\n\
             sys.stderr.flush()\nsys.exit(1)\n",
            launches.to_string_lossy()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_arecord, std::fs::Permissions::from_mode(0o700)).unwrap();

    let logs = crate::logging::capture::start();
    let alsa = AlsaCallBridge::with_binaries(fake_arecord.to_string_lossy(), "aplay");
    let tap = alsa
        .open_uplink_level_tap("hw:0,4", 16_000, 1, UPLINK_AUDIBLE_PEAK)
        .unwrap();

    // Give the immediate-exit fake arecord time to exit and flush stderr.
    std::thread::sleep(std::time::Duration::from_millis(250));

    let recover_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dead_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recover_count = Arc::clone(&recover_calls);
    let recover: UplinkRecoverFn = Arc::new(move |_attempt, on_done| {
        recover_count.fetch_add(1, Ordering::SeqCst);
        on_done(true, 10);
    });
    let dead_count = Arc::clone(&dead_calls);
    let inner = Arc::new(BufferCallAudioSink::new());
    let sink = UplinkProofSink::new(
        "call-m1a-ebusy".to_string(),
        "1".to_string(),
        16_000,
        1,
        Arc::clone(&inner) as Arc<dyn CallAudioSink>,
        Box::new(tap),
        Arc::new(|| CallAudioRoute {
            muted: false,
            speaker: true,
        }),
    )
    .with_recovery(
        MAX_UPLINK_RECOVERY_ATTEMPTS,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        recover,
        Arc::new(move |_| {
            dead_count.fetch_add(1, Ordering::SeqCst);
        }),
    );

    let mut frame = Vec::with_capacity(640);
    for _ in 0..320 {
        frame.extend_from_slice(&4000_i16.to_le_bytes());
    }
    // 60 x 20 ms = 1200 ms of audible reply while recorder delivered 0 frames.
    for _ in 0..60 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    drop(sink);

    let records = logs.records();
    let launch_count = std::fs::read_to_string(&launches)
        .unwrap_or_default()
        .lines()
        .count();
    let stderr_logs: Vec<&String> = records
        .iter()
        .filter(|line| {
            line.contains("uplink level recorder stopped")
                && line.contains("Device or resource busy")
        })
        .collect();
    let unavailable_logs: Vec<&String> = records
        .iter()
        .filter(|line| line.contains("uplink level measurement unavailable"))
        .collect();

    assert_eq!(
        recover_calls.load(Ordering::SeqCst),
        0,
        "0 frames from dead recorder must NEVER trigger voice-path reopen (logs={records:?})"
    );
    assert_eq!(
        dead_calls.load(Ordering::SeqCst),
        0,
        "0 frames from dead recorder must NEVER emit 'the other side cannot hear' (logs={records:?})"
    );
    assert_eq!(
        launch_count, 1,
        "stopped recorder must not spin in a retry loop without a voice-path reopen"
    );
    assert_eq!(
        stderr_logs.len(),
        1,
        "expected recorder stderr logged exactly once per call: {records:?}"
    );
    assert_eq!(
        unavailable_logs.len(),
        1,
        "expected measurement-unavailable warning logged exactly once: {records:?}"
    );
}

/// Row 2563 (M1a): when frames stop mid-call (recorder exits after delivering loud audio), no
/// false alarm fires while stopped and no retry loop runs; when the voice path reopens later
/// (speaker toggle), the recorder restarts once and catches real silence after 300 ms.
#[test]
fn row_2563_mid_call_reader_stop_skips_false_alarm_and_restarts_on_voice_reopen() {
    use super::agent_loop::{BufferCallAudioSink, CallAudioSink};
    use super::uplink_proof::{
        UplinkProofSink, UplinkRecoverFn, MAX_UPLINK_RECOVERY_ATTEMPTS, UPLINK_AUDIBLE_PEAK,
    };
    use crate::local::CallAudioRoute;

    let temp = TestTempDir::new("r2563-midcall-stop-restart");
    let fake_arecord = temp.path().join("arecord");
    let launches = temp.path().join("launches.txt");
    // Launch 1: emit 15 loud frames then exit rc=1 with EIO on stderr.
    // Launch 2 (after speaker toggle reopens voice path): stay alive emitting silent frames.
    std::fs::write(
        &fake_arecord,
        format!(
            concat!(
                "#!/usr/bin/python3\n",
                "import sys, time\n",
                "lf = {:?}\n",
                "with open(lf, 'a') as f:\n",
                "    f.write('1\\n')\n",
                "n = len(open(lf).read().splitlines())\n",
                "loud = (2500).to_bytes(2, 'little', signed=True) * 320\n",
                "quiet = b'\\x00' * 640\n",
                "try:\n",
                "    if n == 1:\n",
                "        for _ in range(15):\n",
                "            sys.stdout.buffer.write(loud)\n",
                "            sys.stdout.buffer.flush()\n",
                "            time.sleep(0.01)\n",
                "        sys.stderr.write('arecord: pcm_read:2272: read error: Input/output error\\n')\n",
                "        sys.stderr.flush()\n",
                "        sys.exit(1)\n",
                "    else:\n",
                "        while True:\n",
                "            sys.stdout.buffer.write(quiet)\n",
                "            sys.stdout.buffer.flush()\n",
                "            time.sleep(0.01)\n",
                "except (BrokenPipeError, KeyboardInterrupt):\n",
                "    sys.exit(0)\n",
            ),
            launches.to_string_lossy()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_arecord, std::fs::Permissions::from_mode(0o700)).unwrap();

    let logs = crate::logging::capture::start();
    let alsa = AlsaCallBridge::with_binaries(fake_arecord.to_string_lossy(), "aplay");
    let tap = alsa
        .open_uplink_level_tap("hw:0,4", 16_000, 1, UPLINK_AUDIBLE_PEAK)
        .unwrap();

    let speaker = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let route_speaker = Arc::clone(&speaker);
    let recover_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dead_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recover_count = Arc::clone(&recover_calls);
    let recover: UplinkRecoverFn = Arc::new(move |_attempt, on_done| {
        recover_count.fetch_add(1, Ordering::SeqCst);
        on_done(true, 15);
    });
    let dead_count = Arc::clone(&dead_calls);
    let inner = Arc::new(BufferCallAudioSink::new());
    let sink = UplinkProofSink::new(
        "call-midcall-stop".to_string(),
        "1".to_string(),
        16_000,
        1,
        Arc::clone(&inner) as Arc<dyn CallAudioSink>,
        Box::new(tap),
        Arc::new(move || CallAudioRoute {
            muted: false,
            speaker: route_speaker.load(Ordering::Acquire),
        }),
    )
    .with_recovery(
        MAX_UPLINK_RECOVERY_ATTEMPTS,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        recover,
        Arc::new(move |_| {
            dead_count.fetch_add(1, Ordering::SeqCst);
        }),
    );

    let mut frame = Vec::with_capacity(640);
    for _ in 0..320 {
        frame.extend_from_slice(&4000_i16.to_le_bytes());
    }

    // Phase 1: wait for Launch 1 to start and emit loud frames -> confirmed reached the line.
    wait_until("launch 1 started", || {
        std::fs::read_to_string(&launches)
            .unwrap_or_default()
            .lines()
            .count()
            >= 1
    });
    std::thread::sleep(std::time::Duration::from_millis(60));
    for _ in 0..5 {
        sink.write_16khz_pcm(&frame).unwrap();
    }

    // Phase 2: wait for Launch 1 to exit mid-call (150 ms) + freshness window (120 ms) to expire.
    std::thread::sleep(std::time::Duration::from_millis(500));
    for _ in 0..50 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    let launches_before_reopen = std::fs::read_to_string(&launches)
        .unwrap_or_default()
        .lines()
        .count();
    assert_eq!(
        recover_calls.load(Ordering::SeqCst),
        0,
        "mid-call recorder stop must NOT trigger false voice-path reopen"
    );
    assert_eq!(
        dead_calls.load(Ordering::SeqCst),
        0,
        "mid-call recorder stop must NOT emit false 'the other side cannot hear'"
    );
    assert_eq!(
        launches_before_reopen, 1,
        "stopped recorder must NOT spin in a retry loop before voice path reopens"
    );

    // Phase 3: speaker toggles (voice path reopens) -> stopped recorder restarts ONCE, now
    // delivering live silent frames -> real silence MUST trigger recovery and dead alert.
    speaker.store(true, Ordering::Release);
    sink.write_16khz_pcm(&frame).unwrap();
    wait_until("launch 2 started after speaker reopen", || {
        std::fs::read_to_string(&launches)
            .unwrap_or_default()
            .lines()
            .count()
            >= 2
    });
    std::thread::sleep(std::time::Duration::from_millis(120));
    // 15 frames (300 ms) -> attempt 1; 15 frames -> attempt 2; 15 frames -> dead alert.
    for _ in 0..50 {
        sink.write_16khz_pcm(&frame).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    drop(sink);

    let launches_after_reopen = std::fs::read_to_string(&launches)
        .unwrap_or_default()
        .lines()
        .count();
    let records = logs.records();
    let stderr_logs: Vec<&String> = records
        .iter()
        .filter(|line| {
            line.contains("uplink level recorder stopped") && line.contains("Input/output error")
        })
        .collect();

    assert_eq!(
        launches_after_reopen, 2,
        "stopped recorder must restart once when voice path reopens on speaker toggle"
    );
    assert_eq!(
        recover_calls.load(Ordering::SeqCst),
        MAX_UPLINK_RECOVERY_ATTEMPTS as usize,
        "after restart, live silent frames must still trigger bounded recovery (logs={records:?})"
    );
    assert_eq!(
        dead_calls.load(Ordering::SeqCst),
        1,
        "after restart and bounded recovery, unrecovered live silent frames must alert 'the other side cannot hear'"
    );
    assert_eq!(
        stderr_logs.len(),
        1,
        "expected mid-call recorder stderr logged exactly once: {records:?}"
    );
}

/// Row 2563 (M1a control): when the uplink level recorder IS alive and delivering silent frames,
/// bounded recovery and `"the other side cannot hear"` MUST still trigger after 300 ms.
#[test]
fn row_2563_live_silent_frames_still_trigger_recovery_and_alert_after_300ms() {
    use super::agent_loop::{BufferCallAudioSink, CallAudioSink};
    use super::uplink_proof::{
        UplinkProofSink, UplinkRecoverFn, MAX_UPLINK_RECOVERY_ATTEMPTS, UPLINK_AUDIBLE_PEAK,
    };
    use crate::local::CallAudioRoute;

    let temp = TestTempDir::new("r2563-live-silent-300ms");
    let fake_arecord = temp.path().join("arecord");
    std::fs::write(
        &fake_arecord,
        "#!/usr/bin/python3\nimport sys, time\nquiet = b'\\x00' * 640\n\
         try:\n  while True:\n    sys.stdout.buffer.write(quiet); sys.stdout.buffer.flush(); time.sleep(0.01)\n\
         except (BrokenPipeError, KeyboardInterrupt):\n  sys.exit(0)\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_arecord, std::fs::Permissions::from_mode(0o700)).unwrap();

    let logs = crate::logging::capture::start();
    let alsa = AlsaCallBridge::with_binaries(fake_arecord.to_string_lossy(), "aplay");
    let tap = alsa
        .open_uplink_level_tap("hw:0,4", 16_000, 1, UPLINK_AUDIBLE_PEAK)
        .unwrap();
    // Wait until live silent frames are flowing.
    std::thread::sleep(std::time::Duration::from_millis(200));

    let recover_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dead_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recover_count = Arc::clone(&recover_calls);
    let recover: UplinkRecoverFn = Arc::new(move |_attempt, on_done| {
        recover_count.fetch_add(1, Ordering::SeqCst);
        on_done(true, 10);
    });
    let dead_count = Arc::clone(&dead_calls);
    let inner = Arc::new(BufferCallAudioSink::new());
    let sink = UplinkProofSink::new(
        "call-live-silent".to_string(),
        "1".to_string(),
        16_000,
        1,
        Arc::clone(&inner) as Arc<dyn CallAudioSink>,
        Box::new(tap),
        Arc::new(|| CallAudioRoute {
            muted: false,
            speaker: true,
        }),
    )
    .with_recovery(
        MAX_UPLINK_RECOVERY_ATTEMPTS,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        recover,
        Arc::new(move |_| {
            dead_count.fetch_add(1, Ordering::SeqCst);
        }),
    );

    let mut frame = Vec::with_capacity(640);
    for _ in 0..320 {
        frame.extend_from_slice(&4000_i16.to_le_bytes());
    }
    // 14 frames (280 ms) -> still under 300 ms threshold: 0 recoveries yet.
    for _ in 0..14 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    assert_eq!(recover_calls.load(Ordering::SeqCst), 0);

    // 15th frame hits 300 ms -> recovery attempt 1 fires immediately.
    sink.write_16khz_pcm(&frame).unwrap();
    assert_eq!(recover_calls.load(Ordering::SeqCst), 1);

    // Next 15 frames (300 ms) -> recovery attempt 2 fires.
    for _ in 0..15 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    assert_eq!(recover_calls.load(Ordering::SeqCst), 2);
    assert_eq!(dead_calls.load(Ordering::SeqCst), 0);

    // Next 15 frames (300 ms) -> exhaustion alerts "the other side cannot hear".
    for _ in 0..15 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    drop(sink);

    let records = logs.records();
    assert_eq!(dead_calls.load(Ordering::SeqCst), 1);
    assert!(
        records
            .iter()
            .any(|line| line.contains("the other side cannot hear")
                && !line.contains("\"uplink_frames\":0")),
        "expected 'the other side cannot hear' with non-zero uplink_frames: {records:?}"
    );
}

/// Row 2563 (second-reader finding on b6290f169977):
/// 1) After an earpiece reply and mid-call recorder exit, muting, toggling speaker ON then OFF
///    (with zero outbound writes while muted) reopens the voice path twice while returning the
///    speaker bit to `false`. Unmuting and speaking MUST still restart the stopped reader once
///    and detect real live silence after 300 ms.
/// 2) When the recorder exits immediately before the first outbound write and a voice-path reopen
///    occurs before that first write, the first write MUST still restart the stopped reader once.
#[test]
fn row_2563_muted_speaker_round_trip_and_pre_first_write_reopen_restart_stopped_reader() {
    use super::agent_loop::{BufferCallAudioSink, CallAudioSink};
    use super::uplink_proof::{wrap_with_alsa_tap, UplinkRecoverFn, MAX_UPLINK_RECOVERY_ATTEMPTS};

    // --- Sub-case 1: muted speaker ON -> OFF round trip after earpiece reply ---
    {
        let mut phone = phone_with_two_outputs("r2563-muted-round-trip");
        let (owner, listener) = VoiceOwner::bind(&phone);
        phone.socket = Some(owner.path.clone());
        let bench = Q6VoiceDriverBench::new(&phone);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = bench.serve_reopens(listener, Arc::clone(&stop));

        let fake_arecord = phone.dir.path().join("fake-arecord-roundtrip");
        let launches = phone.dir.path().join("launches-roundtrip.txt");
        // Launch 1: emit 15 loud frames then exit rc=1 (simulates mid-call recorder exit).
        // Launch 2 (after muted speaker ON -> OFF reopens): stream live silent frames.
        std::fs::write(
            &fake_arecord,
            format!(
                concat!(
                    "#!/usr/bin/python3\n",
                    "import sys, time\n",
                    "lf = {:?}\n",
                    "with open(lf, 'a') as f:\n",
                    "    f.write('1\\n')\n",
                    "n = len(open(lf).read().splitlines())\n",
                    "loud = (2500).to_bytes(2, 'little', signed=True) * 320\n",
                    "quiet = b'\\x00' * 640\n",
                    "try:\n",
                    "    if n == 1:\n",
                    "        for _ in range(15):\n",
                    "            sys.stdout.buffer.write(loud)\n",
                    "            sys.stdout.buffer.flush()\n",
                    "            time.sleep(0.01)\n",
                    "        sys.stderr.write('arecord: read error: Input/output error\\n')\n",
                    "        sys.stderr.flush()\n",
                    "        sys.exit(1)\n",
                    "    else:\n",
                    "        while True:\n",
                    "            sys.stdout.buffer.write(quiet)\n",
                    "            sys.stdout.buffer.flush()\n",
                    "            time.sleep(0.01)\n",
                    "except (BrokenPipeError, KeyboardInterrupt):\n",
                    "    sys.exit(0)\n",
                ),
                launches.to_string_lossy()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_arecord, std::fs::Permissions::from_mode(0o700)).unwrap();

        let bridge: Arc<dyn CallAudioBridge> = Arc::new(bench_agent_bridge(&phone));
        bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
        bridge.on_call_active("1").unwrap();

        let recover_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dead_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let recover_count = Arc::clone(&recover_calls);
        let recover_bridge = Arc::clone(&bridge);
        let recover: UplinkRecoverFn = Arc::new(move |_attempt, on_done| {
            recover_count.fetch_add(1, Ordering::SeqCst);
            let reopened = recover_bridge.recover_silent_uplink("1").unwrap_or(false);
            on_done(reopened, 15);
        });
        let dead_count = Arc::clone(&dead_calls);
        let inner = Arc::new(BufferCallAudioSink::new());
        let sink = wrap_with_alsa_tap(
            "call-muted-round-trip".to_string(),
            "1".to_string(),
            Arc::clone(&inner) as Arc<dyn CallAudioSink>,
            &fake_arecord.to_string_lossy(),
            "hw:0,4",
            16_000,
            1,
            Arc::clone(&bridge),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recover,
            Arc::new(move |_| {
                dead_count.fetch_add(1, Ordering::SeqCst);
            }),
        );

        let mut frame = Vec::with_capacity(640);
        for _ in 0..320 {
            frame.extend_from_slice(&4000_i16.to_le_bytes());
        }

        // Phase 1: reply 1 on earpiece (speaker=false) while Launch 1 streams loud frames.
        wait_until("round-trip launch 1 started", || {
            std::fs::read_to_string(&launches)
                .unwrap_or_default()
                .lines()
                .count()
                >= 1
        });
        std::thread::sleep(std::time::Duration::from_millis(60));
        for _ in 0..5 {
            sink.write_16khz_pcm(&frame).unwrap();
        }

        // Phase 2: Launch 1 exits mid-call and freshness expires -> no false alarm, no retry loop.
        std::thread::sleep(std::time::Duration::from_millis(500));
        for _ in 0..40 {
            sink.write_16khz_pcm(&frame).unwrap();
        }
        assert_eq!(recover_calls.load(Ordering::SeqCst), 0);
        assert_eq!(dead_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            std::fs::read_to_string(&launches)
                .unwrap_or_default()
                .lines()
                .count(),
            1
        );

        // Phase 3: mute, toggle speaker ON then OFF (two real reopens, NO outbound writes while
        // muted), then unmute back on earpiece (speaker bit unchanged at false).
        bridge.set_audio_route("1", true, false).unwrap();
        bridge.set_audio_route("1", true, true).unwrap();
        bridge.set_audio_route("1", true, false).unwrap();
        bridge.set_audio_route("1", false, false).unwrap();

        // Phase 4: reply 2 writes on earpiece -> stopped reader MUST restart once and catch live
        // silence after 300 ms, running bounded recovery (2 attempts) then dead alert (1).
        sink.write_16khz_pcm(&frame).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1200);
        while std::time::Instant::now() < deadline
            && std::fs::read_to_string(&launches)
                .unwrap_or_default()
                .lines()
                .count()
                < 2
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let launches_after_round_trip = std::fs::read_to_string(&launches)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            launches_after_round_trip, 2,
            "muted speaker ON->OFF round trip reopened voice path twice and MUST restart stopped reader once"
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
        for _ in 0..55 {
            sink.write_16khz_pcm(&frame).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(sink);
        bridge.stop_bridge("1").unwrap();
        stop.store(true, Ordering::Release);
        server.join().unwrap();

        assert_eq!(
            recover_calls.load(Ordering::SeqCst),
            MAX_UPLINK_RECOVERY_ATTEMPTS as usize,
            "after muted round-trip restart, bounded recovery must run exactly MAX_UPLINK_RECOVERY_ATTEMPTS times without looping"
        );
        assert_eq!(
            dead_calls.load(Ordering::SeqCst),
            1,
            "after muted round-trip restart and exhausted recovery, 'the other side cannot hear' must fire once"
        );
    }

    // --- Sub-case 2: voice-path reopen before the very first outbound write ---
    {
        let mut phone = phone_with_two_outputs("r2563-pre-first-write-reopen");
        let (owner, listener) = VoiceOwner::bind(&phone);
        phone.socket = Some(owner.path.clone());
        let bench = Q6VoiceDriverBench::new(&phone);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = bench.serve_reopens(listener, Arc::clone(&stop));

        let fake_arecord = phone.dir.path().join("fake-arecord-prefirst");
        let launches = phone.dir.path().join("launches-prefirst.txt");
        // Launch 1 exits immediately (EBUSY); Launch 2 streams live silent frames.
        std::fs::write(
            &fake_arecord,
            format!(
                concat!(
                    "#!/usr/bin/python3\n",
                    "import sys, time\n",
                    "lf = {:?}\n",
                    "with open(lf, 'a') as f:\n",
                    "    f.write('1\\n')\n",
                    "n = len(open(lf).read().splitlines())\n",
                    "quiet = b'\\x00' * 640\n",
                    "try:\n",
                    "    if n == 1:\n",
                    "        sys.stderr.write('arecord: audio open error: Device or resource busy\\n')\n",
                    "        sys.stderr.flush()\n",
                    "        sys.exit(1)\n",
                    "    else:\n",
                    "        while True:\n",
                    "            sys.stdout.buffer.write(quiet)\n",
                    "            sys.stdout.buffer.flush()\n",
                    "            time.sleep(0.01)\n",
                    "except (BrokenPipeError, KeyboardInterrupt):\n",
                    "    sys.exit(0)\n",
                ),
                launches.to_string_lossy()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_arecord, std::fs::Permissions::from_mode(0o700)).unwrap();

        let bridge: Arc<dyn CallAudioBridge> = Arc::new(bench_agent_bridge(&phone));
        bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
        bridge.on_call_active("1").unwrap();

        let recover_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dead_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let recover_count = Arc::clone(&recover_calls);
        let recover_bridge = Arc::clone(&bridge);
        let recover: UplinkRecoverFn = Arc::new(move |_attempt, on_done| {
            recover_count.fetch_add(1, Ordering::SeqCst);
            let reopened = recover_bridge.recover_silent_uplink("1").unwrap_or(false);
            on_done(reopened, 15);
        });
        let dead_count = Arc::clone(&dead_calls);
        let inner = Arc::new(BufferCallAudioSink::new());
        let sink = wrap_with_alsa_tap(
            "call-pre-first-write".to_string(),
            "1".to_string(),
            Arc::clone(&inner) as Arc<dyn CallAudioSink>,
            &fake_arecord.to_string_lossy(),
            "hw:0,4",
            16_000,
            1,
            Arc::clone(&bridge),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
            recover,
            Arc::new(move |_| {
                dead_count.fetch_add(1, Ordering::SeqCst);
            }),
        );

        // Wait for Launch 1 to exit immediately (EBUSY) before any outbound write.
        std::thread::sleep(std::time::Duration::from_millis(250));
        assert_eq!(
            std::fs::read_to_string(&launches)
                .unwrap_or_default()
                .lines()
                .count(),
            1
        );

        // Reopen voice path via speaker switch BEFORE the very first outbound write.
        bridge.set_audio_route("1", false, true).unwrap();

        let mut frame = Vec::with_capacity(640);
        for _ in 0..320 {
            frame.extend_from_slice(&4000_i16.to_le_bytes());
        }
        sink.write_16khz_pcm(&frame).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1200);
        while std::time::Instant::now() < deadline
            && std::fs::read_to_string(&launches)
                .unwrap_or_default()
                .lines()
                .count()
                < 2
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let launches_after_prefirst = std::fs::read_to_string(&launches)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            launches_after_prefirst, 2,
            "voice-path reopen before the very first outbound write MUST restart stopped reader once"
        );
        std::thread::sleep(std::time::Duration::from_millis(120));
        for _ in 0..55 {
            sink.write_16khz_pcm(&frame).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        drop(sink);
        bridge.stop_bridge("1").unwrap();
        stop.store(true, Ordering::Release);
        server.join().unwrap();

        assert_eq!(
            recover_calls.load(Ordering::SeqCst),
            MAX_UPLINK_RECOVERY_ATTEMPTS as usize
        );
        assert_eq!(dead_calls.load(Ordering::SeqCst), 1);
    }
}

/// Row 2563 (review P2 on 978afa6b110a): when `recover_silent_uplink()` succeeds at `reopen_voice()`
/// (incrementing `voice_reopen_count`) but subsequently fails in switch re-arm or `PLAYBACK_MIXER`
/// setup (`on_done(false, ...)`), the next reply's sink writes (occurring AFTER completion) must
/// NOT misclassify the attempt's own reopen as an external route change or reset `recovery_attempts`.
/// The call must stop after 2 attempts and emit `"the other side cannot hear"` once.
#[test]
fn row_2563_recovery_reopen_with_mixer_failure_preserves_retry_budget() {
    use super::agent_loop::{BufferCallAudioSink, CallAudioSink};
    use super::uplink_proof::{wrap_with_alsa_tap, UplinkRecoverFn, MAX_UPLINK_RECOVERY_ATTEMPTS};

    let mut phone = phone_with_two_outputs("r2563-recover-mixer-fail");
    let (owner, listener) = VoiceOwner::bind(&phone);
    phone.socket = Some(owner.path.clone());
    let bench = Q6VoiceDriverBench::new(&phone);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server = bench.serve_reopens(listener, Arc::clone(&stop));

    let fake_arecord = phone.dir.path().join("fake-arecord-silent-mixer-fail");
    std::fs::write(
        &fake_arecord,
        concat!(
            "#!/usr/bin/python3\n",
            "import sys, time\n",
            "quiet = b'\\x00' * 640\n",
            "try:\n",
            "    while True:\n",
            "        sys.stdout.buffer.write(quiet)\n",
            "        sys.stdout.buffer.flush()\n",
            "        time.sleep(0.01)\n",
            "except (BrokenPipeError, KeyboardInterrupt):\n",
            "    sys.exit(0)\n",
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_arecord, std::fs::Permissions::from_mode(0o700)).unwrap();

    let bridge: Arc<dyn CallAudioBridge> = Arc::new(bench_agent_bridge(&phone));
    bridge.start_bridge("1", CallAudioUse::KernelVoice).unwrap();
    bridge.on_call_active("1").unwrap();

    // Inject post-reopen mixer failure: `reopen_voice()` succeeds (incrementing voice_reopens),
    // then setting `PLAYBACK_MIXER` fails so `recover_silent_uplink()` returns `Err(...)`.
    std::fs::write(
        phone.dir.path().join("fail-cset"),
        format!("{PLAYBACK_MIXER}=on\n"),
    )
    .unwrap();

    let recover_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dead_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let recover_count = Arc::clone(&recover_calls);
    let recover_bridge = Arc::clone(&bridge);
    let recover: UplinkRecoverFn = Arc::new(move |_attempt, on_done| {
        recover_count.fetch_add(1, Ordering::SeqCst);
        let reopened = matches!(recover_bridge.recover_silent_uplink("1"), Ok(true));
        assert!(
            !reopened,
            "expected mixer failure after reopen_voice() to report reopened=false"
        );
        on_done(reopened, 15);
    });
    let dead_count = Arc::clone(&dead_calls);
    let inner = Arc::new(BufferCallAudioSink::new());
    let sink = wrap_with_alsa_tap(
        "call-recover-mixer-fail".to_string(),
        "1".to_string(),
        Arc::clone(&inner) as Arc<dyn CallAudioSink>,
        &fake_arecord.to_string_lossy(),
        "hw:0,4",
        16_000,
        1,
        Arc::clone(&bridge),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
        recover,
        Arc::new(move |_| {
            dead_count.fetch_add(1, Ordering::SeqCst);
        }),
    );

    // Wait for live silent frames to flow.
    std::thread::sleep(std::time::Duration::from_millis(200));

    let mut frame = Vec::with_capacity(640);
    for _ in 0..320 {
        frame.extend_from_slice(&4000_i16.to_le_bytes());
    }

    // Reply 1: 15 frames (300 ms) -> triggers recovery attempt 1 (completes synchronously with
    // voice_reopens 0 -> 1 and on_done(false) before Reply 2 writes any frame).
    for _ in 0..15 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    sink.finish_turn_playback().unwrap();
    assert_eq!(recover_calls.load(Ordering::SeqCst), 1);
    assert_eq!(bridge.voice_reopen_count("1"), 1);
    assert_eq!(dead_calls.load(Ordering::SeqCst), 0);

    // Reply 2: 15 frames (300 ms) -> triggers recovery attempt 2 (voice_reopens 1 -> 2,
    // on_done(false) before Reply 3 writes any frame).
    for _ in 0..15 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    sink.finish_turn_playback().unwrap();
    assert_eq!(recover_calls.load(Ordering::SeqCst), 2);
    assert_eq!(bridge.voice_reopen_count("1"), 2);
    assert_eq!(dead_calls.load(Ordering::SeqCst), 0);

    // Reply 3: 15 frames (300 ms) -> retry budget (2) is exhausted; must NOT reopen a 3rd time
    // and MUST emit "the other side cannot hear" once.
    for _ in 0..15 {
        sink.write_16khz_pcm(&frame).unwrap();
    }
    sink.finish_turn_playback().unwrap();
    drop(sink);
    // Clear injected failure before restoring mixer on teardown.
    let _ = std::fs::remove_file(phone.dir.path().join("fail-cset"));
    bridge.stop_bridge("1").unwrap();
    stop.store(true, Ordering::Release);
    server.join().unwrap();

    assert_eq!(
        recover_calls.load(Ordering::SeqCst),
        MAX_UPLINK_RECOVERY_ATTEMPTS as usize,
        "post-reopen mixer failure must preserve the retry budget and never reopen beyond MAX_UPLINK_RECOVERY_ATTEMPTS"
    );
    assert_eq!(
        dead_calls.load(Ordering::SeqCst),
        1,
        "after 2 failed-mixer recovery attempts, 'the other side cannot hear' must fire once"
    );
}

/// Row 1803: two soft tones play on the active call output (earpiece or speaker) at call volume
/// for both person and agent calls, drain completely before call mode stops, and never play when unbridged.
#[test]
fn row_1803_end_tones_play_on_active_call_sink_for_person_and_agent_calls() {
    let tones = super::end_tones::pcm();
    for audio_use in [CallAudioUse::Person, CallAudioUse::KernelVoice] {
        for speaker in [false, true] {
            let phone = phone_with_two_outputs("q6-end-tones");
            let before = phone.mixer();
            let bridge = agent_bridge(&phone);
            assert!(
                !bridge.plays_end_tones(),
                "no tones before a call is bridged"
            );
            bridge.play_end_tones("7");
            assert!(phone.log("pacat.log").is_empty());

            bridge.start_bridge("7", audio_use).unwrap();
            bridge.set_audio_route("7", false, speaker).unwrap();
            let sink = if speaker { LOUD_SINK } else { EAR_SINK };
            wait_until("active call output is default", || {
                phone.file("default.sink") == sink
            });
            assert!(bridge.plays_end_tones());

            bridge.play_end_tones("7");
            // Drained completely before returning so stop_bridge never cuts off the tones.
            assert_eq!(heard(&phone, sink), tones);
            bridge.stop_bridge("7").unwrap();
            assert_eq!(phone.mixer(), before);
        }
    }
}
