// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/*
 * Descriptor-bound POSIX openat(2) / fdopendir(3) / fstat(2) folder reader for Chariox Desktop.
 * Every directory descent uses O_DIRECTORY | O_NOFOLLOW relative to the already-verified parent dir_fd,
 * and every leaf file read uses O_NOFOLLOW | O_NONBLOCK + fstat(S_ISREG) relative to its parent dir_fd.
 * Output protocol on stdout:
 *   Success: 0x00 | u32be(app_json_len) | app_json | u32be(nfiles) | [u32be(path_len) | path | u32be(data_len) | data]*
 *   Failure: 0x01 | u32be(code_len) | code | u32be(msg_len) | msg
 */
#ifdef __APPLE__
#define _DARWIN_C_SOURCE
#endif
#define _POSIX_C_SOURCE 200809L
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

typedef struct {
  dev_t dev;
  ino_t ino;
} DevIno;

typedef struct {
  char *path;
  uint8_t *data;
  size_t len;
} PackedFile;

typedef struct {
  size_t max_bytes;
  size_t max_files;
  size_t total_bytes;
  int use_hook;
  DevIno *visited;
  size_t visited_len;
  size_t visited_cap;
  PackedFile *files;
  size_t files_len;
  size_t files_cap;
} PackCtx;

static void write_all(int fd, const void *buf, size_t len) {
  const uint8_t *p = (const uint8_t *)buf;
  while (len > 0) {
    ssize_t n = write(fd, p, len);
    if (n < 0) {
      if (errno == EINTR) continue;
      _exit(2);
    }
    p += (size_t)n;
    len -= (size_t)n;
  }
}

static void write_u32be(int fd, uint32_t v) {
  uint8_t b[4] = {
    (uint8_t)((v >> 24) & 0xff),
    (uint8_t)((v >> 16) & 0xff),
    (uint8_t)((v >> 8) & 0xff),
    (uint8_t)(v & 0xff),
  };
  write_all(fd, b, 4);
}

static void fail(const char *code, const char *msg) {
  uint8_t tag = 0x01;
  uint32_t clen = (uint32_t)strlen(code);
  uint32_t mlen = (uint32_t)strlen(msg);
  write_all(STDOUT_FILENO, &tag, 1);
  write_u32be(STDOUT_FILENO, clen);
  write_all(STDOUT_FILENO, code, clen);
  write_u32be(STDOUT_FILENO, mlen);
  write_all(STDOUT_FILENO, msg, mlen);
  _exit(0);
}

static void *xmalloc(size_t n) {
  void *p = malloc(n ? n : 1);
  if (!p) fail("invalid_dev_folder", "Out of memory during dev pack");
  return p;
}

static void *xrealloc(void *ptr, size_t n) {
  void *p = realloc(ptr, n ? n : 1);
  if (!p) fail("invalid_dev_folder", "Out of memory during dev pack");
  return p;
}

static char *xstrdup(const char *s) {
  size_t len = strlen(s) + 1;
  char *out = (char *)xmalloc(len);
  memcpy(out, s, len);
  return out;
}

static int ends_with(const char *s, const char *suffix) {
  size_t sl = strlen(s), sufl = strlen(suffix);
  return sl >= sufl && memcmp(s + sl - sufl, suffix, sufl) == 0;
}

static int is_ignored_segment(const char *seg) {
  if (!seg[0] || seg[0] == '.') return 1;
  if (strcmp(seg, "target") == 0 || strcmp(seg, "node_modules") == 0 || strcmp(seg, "dist") == 0) return 1;
  return 0;
}

static int is_ignored_rel(const char *rel) {
  if (!rel[0]) return 1;
  const char *p = rel;
  const char *leaf = rel;
  while (*p) {
    const char *slash = strchr(p, '/');
    size_t len = slash ? (size_t)(slash - p) : strlen(p);
    if (len == 0) return 1;
    char seg[256];
    if (len < sizeof(seg)) {
      memcpy(seg, p, len);
      seg[len] = '\0';
      if (is_ignored_segment(seg)) return 1;
    } else if (p[0] == '.') {
      return 1;
    }
    leaf = p;
    if (!slash) break;
    p = slash + 1;
  }
  if (ends_with(leaf, "~") || ends_with(leaf, ".swp") || ends_with(leaf, ".tmp")) return 1;
  return 0;
}

static int is_reserved_control(const char *rel) {
  return strcmp(rel, "manifest.json") == 0
    || strcmp(rel, "integrity.json") == 0
    || strcmp(rel, "signatures/publisher.sig") == 0;
}

static int mark_visited(PackCtx *ctx, dev_t dev, ino_t ino) {
  for (size_t i = 0; i < ctx->visited_len; i++) {
    if (ctx->visited[i].dev == dev && ctx->visited[i].ino == ino) return 0;
  }
  if (ctx->visited_len == ctx->visited_cap) {
    ctx->visited_cap = ctx->visited_cap ? ctx->visited_cap * 2 : 32;
    ctx->visited = (DevIno *)xrealloc(ctx->visited, ctx->visited_cap * sizeof(DevIno));
  }
  ctx->visited[ctx->visited_len++] = (DevIno){ .dev = dev, .ino = ino };
  return 1;
}

static void notify_dir_opened(PackCtx *ctx, const char *rel_dir) {
  if (!ctx->use_hook) return;
  fprintf(stderr, "DIR_OPENED:%s\n", rel_dir);
  fflush(stderr);
  int ch;
  while ((ch = getchar()) != '\n' && ch != EOF) {}
}

static uint8_t *read_fd_bounded(int dir_fd, const char *name, size_t limit, const char *label, int is_app_json, size_t *out_len) {
  int flags = O_RDONLY | O_NOFOLLOW | O_NONBLOCK;
  int fd = openat(dir_fd, name, flags);
  if (fd < 0) {
    int err = errno;
    if (err == ELOOP) {
      char msg[512];
      snprintf(msg, sizeof(msg), "Symlink rejected inside App folder: %s", label);
      fail("invalid_dev_folder", msg);
    }
    if (err == ENOENT && is_app_json) {
      fail("source_unavailable", "App folder must contain app.json");
    }
    char msg[512];
    snprintf(msg, sizeof(msg), "Cannot open %s: %s", label, strerror(err));
    fail("invalid_dev_folder", msg);
  }
  struct stat st;
  if (fstat(fd, &st) != 0) {
    int err = errno;
    close(fd);
    char msg[512];
    snprintf(msg, sizeof(msg), "Cannot stat %s: %s", label, strerror(err));
    fail("invalid_dev_folder", msg);
  }
  if (!S_ISREG(st.st_mode)) {
    close(fd);
    char msg[512];
    snprintf(msg, sizeof(msg), "Expected regular file for %s", label);
    fail("invalid_dev_folder", msg);
  }

  size_t cap = 4096;
  size_t total = 0;
  uint8_t *buf = (uint8_t *)xmalloc(cap);
  for (;;) {
    size_t rem = limit - total + 1;
    size_t chunk_sz = rem < 65536 ? rem : 65536;
    if (total + chunk_sz > cap) {
      while (total + chunk_sz > cap) cap *= 2;
      buf = (uint8_t *)xrealloc(buf, cap);
    }
    ssize_t n = read(fd, buf + total, chunk_sz);
    if (n < 0) {
      if (errno == EINTR) continue;
      int err = errno;
      close(fd);
      free(buf);
      char msg[512];
      snprintf(msg, sizeof(msg), "Read error on %s: %s", label, strerror(err));
      fail("invalid_dev_folder", msg);
    }
    if (n == 0) break;
    total += (size_t)n;
    if (total > limit) {
      close(fd);
      free(buf);
      fail("invalid_dev_folder", "Dev bundle exceeds maximum byte limit");
    }
  }
  close(fd);
  *out_len = total;
  return buf;
}

static int cmp_str_ptr(const void *a, const void *b) {
  const char *sa = *(const char *const *)a;
  const char *sb = *(const char *const *)b;
  return strcmp(sa, sb);
}

static void walk_dir(PackCtx *ctx, int cur_fd, const char *prefix) {
  struct stat cur_st;
  if (fstat(cur_fd, &cur_st) != 0) {
    fail("invalid_dev_folder", "Cannot fstat verified directory");
  }
  if (!mark_visited(ctx, cur_st.st_dev, cur_st.st_ino)) return;

  if (prefix[0] == '\0') {
    notify_dir_opened(ctx, "bundle");
  } else {
    char hook_label[1024];
    snprintf(hook_label, sizeof(hook_label), "bundle/%s", prefix);
    notify_dir_opened(ctx, hook_label);
  }

  int dup_fd = dup(cur_fd);
  if (dup_fd < 0) fail("invalid_dev_folder", "Cannot duplicate directory descriptor");
  DIR *dir = fdopendir(dup_fd);
  if (!dir) {
    close(dup_fd);
    fail("invalid_dev_folder", "Cannot list verified directory");
  }

  char **names = NULL;
  size_t names_len = 0, names_cap = 0;
  struct dirent *ent;
  while ((ent = readdir(dir)) != NULL) {
    if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
    if (names_len == names_cap) {
      names_cap = names_cap ? names_cap * 2 : 32;
      names = (char **)xrealloc(names, names_cap * sizeof(char *));
    }
    names[names_len++] = xstrdup(ent->d_name);
  }
  closedir(dir);

  if (names_len > 1) qsort(names, names_len, sizeof(char *), cmp_str_ptr);

  for (size_t i = 0; i < names_len; i++) {
    const char *name = names[i];
    size_t rel_len = (prefix[0] ? strlen(prefix) + 1 : 0) + strlen(name) + 1;
    char *rel = (char *)xmalloc(rel_len);
    if (prefix[0]) snprintf(rel, rel_len, "%s/%s", prefix, name);
    else snprintf(rel, rel_len, "%s", name);

    if (is_ignored_rel(rel)) {
      free(rel);
      continue;
    }
    if (is_reserved_control(rel)) {
      char msg[512];
      snprintf(msg, sizeof(msg), "bundle/ must not contain reserved package control file: %s", rel);
      fail("invalid_dev_folder", msg);
    }

    struct stat est;
    if (fstatat(cur_fd, name, &est, AT_SYMLINK_NOFOLLOW) != 0) {
      char msg[512];
      snprintf(msg, sizeof(msg), "Cannot stat bundle/%s: %s", rel, strerror(errno));
      fail("invalid_dev_folder", msg);
    }
    if (S_ISLNK(est.st_mode)) {
      char msg[512];
      snprintf(msg, sizeof(msg), "Symlink rejected inside App folder: bundle/%s", rel);
      fail("invalid_dev_folder", msg);
    }
    if (S_ISDIR(est.st_mode)) {
      int child_fd = openat(cur_fd, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
      if (child_fd < 0) {
        int err = errno;
        char msg[512];
        if (err == ELOOP || err == ENOTDIR) {
          snprintf(msg, sizeof(msg), "Symlinked or replaced ancestor directory rejected: bundle/%s", rel);
        } else {
          snprintf(msg, sizeof(msg), "Cannot open directory bundle/%s: %s", rel, strerror(err));
        }
        fail("invalid_dev_folder", msg);
      }
      walk_dir(ctx, child_fd, rel);
      close(child_fd);
      free(rel);
    } else if (S_ISREG(est.st_mode)) {
      if (ctx->files_len >= ctx->max_files) {
        fail("invalid_dev_folder", "Dev bundle exceeds maximum file count");
      }
      if (ctx->total_bytes > ctx->max_bytes) {
        fail("invalid_dev_folder", "Dev bundle exceeds maximum byte limit");
      }
      size_t rem = ctx->max_bytes - ctx->total_bytes;
      char label[1024];
      snprintf(label, sizeof(label), "bundle/%s", rel);
      size_t data_len = 0;
      uint8_t *data = read_fd_bounded(cur_fd, name, rem, label, 0, &data_len);
      ctx->total_bytes += data_len;
      if (ctx->files_len == ctx->files_cap) {
        ctx->files_cap = ctx->files_cap ? ctx->files_cap * 2 : 32;
        ctx->files = (PackedFile *)xrealloc(ctx->files, ctx->files_cap * sizeof(PackedFile));
      }
      ctx->files[ctx->files_len++] = (PackedFile){ .path = rel, .data = data, .len = data_len };
    } else {
      free(rel);
    }
  }

  for (size_t i = 0; i < names_len; i++) free(names[i]);
  free(names);
}

int main(int argc, char **argv) {
  if (argc < 5) fail("invalid_dev_folder", "Invalid arguments to openat-pack");
  const char *root_path = argv[1];
  size_t max_bytes = (size_t)strtoull(argv[2], NULL, 10);
  size_t max_files = (size_t)strtoull(argv[3], NULL, 10);
  int use_hook = strcmp(argv[4], "1") == 0;

  int root_fd = open(root_path, O_RDONLY | O_DIRECTORY);
  if (root_fd < 0) {
    fail("source_unavailable", "App folder does not exist");
  }

  size_t app_json_len = 0;
  uint8_t *app_json = read_fd_bounded(root_fd, "app.json", max_bytes, "app.json", 1, &app_json_len);

  int bundle_fd = openat(root_fd, "bundle", O_RDONLY | O_DIRECTORY | O_NOFOLLOW);
  if (bundle_fd < 0) {
    int err = errno;
    close(root_fd);
    if (err == ENOENT) fail("source_unavailable", "App folder must contain a ready-to-package bundle/ directory");
    if (err == ELOOP || err == ENOTDIR) fail("invalid_dev_folder", "Symlinked or non-directory bundle/ rejected");
    fail("source_unavailable", "App folder must contain a ready-to-package bundle/ directory");
  }

  PackCtx ctx = {
    .max_bytes = max_bytes,
    .max_files = max_files,
    .total_bytes = 0,
    .use_hook = use_hook,
    .visited = NULL,
    .visited_len = 0,
    .visited_cap = 0,
    .files = NULL,
    .files_len = 0,
    .files_cap = 0,
  };

  walk_dir(&ctx, bundle_fd, "");
  close(bundle_fd);
  close(root_fd);

  uint8_t ok_tag = 0x00;
  write_all(STDOUT_FILENO, &ok_tag, 1);
  write_u32be(STDOUT_FILENO, (uint32_t)app_json_len);
  write_all(STDOUT_FILENO, app_json, app_json_len);
  write_u32be(STDOUT_FILENO, (uint32_t)ctx.files_len);
  for (size_t i = 0; i < ctx.files_len; i++) {
    uint32_t plen = (uint32_t)strlen(ctx.files[i].path);
    write_u32be(STDOUT_FILENO, plen);
    write_all(STDOUT_FILENO, ctx.files[i].path, plen);
    write_u32be(STDOUT_FILENO, (uint32_t)ctx.files[i].len);
    write_all(STDOUT_FILENO, ctx.files[i].data, ctx.files[i].len);
    free(ctx.files[i].path);
    free(ctx.files[i].data);
  }
  free(ctx.files);
  free(ctx.visited);
  free(app_json);
  return 0;
}
