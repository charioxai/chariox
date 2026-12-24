#!/usr/bin/env python3
"""Checks, downloads and streams the prebuilt slice image of a signed release.

A managed release ships slice-image.json and its archive; its signed manifest
lists both by size and SHA-256, and the installer verified them before copying
them to a root-owned directory. A release bundle ships only slice-image.json,
which names the archive in the same release by URL, size and SHA-256. The
provisioner repeats the checks that bind the archive to this host's slice build
context before anything reaches `docker load`.

  released-slice-image.py describe DIR REVISION PROTOCOL ARCH
  released-slice-image.py describe-download DESCRIPTOR REVISION PROTOCOL ARCH
  released-slice-image.py lock DESCRIPTOR_NUMBER
  released-slice-image.py download URL ARCHIVE SIZE SHA256
  released-slice-image.py verify ARCHIVE SIZE SHA256
  released-slice-image.py stream ARCHIVE

`describe` prints one tab separated line: tag, archive path, size, SHA-256 and
the comma separated root filesystem layer digests; `describe-download` prints the
URL in place of the path. `download` continues an unfinished ARCHIVE and leaves
it verified. `lock`, `download`, `verify` and `stream` log `[slice-linux]
progress: ...` lines that clients show during a first start. Every failure exits
non-zero and says what to do next.
"""
import fcntl
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import time
from urllib.parse import urlsplit

SCHEMA = "chariox.slice-image.v1"
DESCRIPTOR = "slice-image.json"
SHA256 = re.compile(r"^[a-f0-9]{64}$")
LAYER = re.compile(r"^sha256:[a-f0-9]{64}$")
TAG = re.compile(r"^chariox-slice-release:[A-Za-z0-9_.-]{1,100}$")
# Plain HTTP only from this machine itself: a proxy or a local mirror.
DOWNLOAD_URL = re.compile(r"^(https://[A-Za-z0-9.-]+|http://127\.0\.0\.1)(:[0-9]{1,5})?/[A-Za-z0-9._~%/+-]+$")
ARCHIVE_NAME = re.compile(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,100}$")
CHUNK = 1 << 20
# Tries in a row that brought no new byte before a download gives up, about half a minute without a connection.
IDLE_TRIES = 5
# The server does not continue a file; it has to start over.
CURL_CANNOT_CONTINUE = 33
CURL_CANNOT_WRITE = 23
PROGRESS_STEP_PERCENT = 2


def fail(message):
    print(f"[slice-image] error: {message}", file=sys.stderr)
    sys.exit(1)


def note(text):
    """A log line with what the sentence of a failure leaves out."""
    print(f"[slice-image] {text}", file=sys.stderr, flush=True)


def require_trusted_file(path, what):
    """Only a regular file that nobody but root or this user can change."""
    try:
        metadata = os.lstat(path)
    except OSError:
        fail(f"{what} is missing: {path}. Reinstall the Chariox release bundle.")
    if not stat.S_ISREG(metadata.st_mode):
        fail(f"{what} must be a regular file, not a link: {path}")
    if metadata.st_uid not in (0, os.getuid()):
        fail(f"{what} is owned by another user: {path}. Reinstall the Chariox release bundle.")
    if metadata.st_mode & (stat.S_IWGRP | stat.S_IWOTH):
        fail(f"{what} is writable by other users: {path}. Reinstall the Chariox release bundle.")
    return metadata


def read_descriptor(descriptor_path, revision, protocol, architecture):
    require_trusted_file(descriptor_path, "the slice image descriptor")
    with open(descriptor_path, "rb") as source:
        try:
            descriptor = json.loads(source.read(1 << 20))
        except ValueError:
            fail(f"{descriptor_path} is not valid JSON. Reinstall the Chariox release bundle.")
    archive = descriptor.get("archive") if isinstance(descriptor, dict) else None
    layers = descriptor.get("rootfsLayers") if isinstance(descriptor, dict) else None
    valid = (
        isinstance(archive, dict)
        and isinstance(descriptor.get("imageId"), str) and LAYER.fullmatch(descriptor["imageId"])
        and descriptor.get("schema") == SCHEMA
        and isinstance(descriptor.get("tag"), str) and TAG.match(descriptor["tag"])
        and isinstance(archive.get("name"), str) and ARCHIVE_NAME.match(archive["name"])
        and type(archive.get("size")) is int and archive["size"] > 0
        and isinstance(archive.get("sha256"), str) and SHA256.match(archive["sha256"])
        and isinstance(layers, list) and layers and all(isinstance(layer, str) and LAYER.match(layer) for layer in layers)
    )
    if not valid:
        fail(f"{descriptor_path} is not a {SCHEMA} descriptor. Reinstall the Chariox release bundle.")
    if descriptor.get("architecture") != architecture:
        fail(f"this release has a {descriptor.get('architecture')} slice image but Docker runs {architecture}. "
             f"Use a Docker engine for {descriptor.get('architecture')} or install the release bundle for this machine.")
    if descriptor.get("runtimeSourceRevision") != revision or descriptor.get("relayPeerProtocolVersion") != protocol:
        fail("the shipped slice image was built from different runtime sources than the installed slice build context "
             f"(image {descriptor.get('runtimeSourceRevision')}, protocol {descriptor.get('relayPeerProtocolVersion')}; "
             f"context {revision}, protocol {protocol}). Reinstall the Chariox release bundle.")
    return descriptor


def describe(directory, revision, protocol, architecture):
    descriptor = read_descriptor(os.path.join(directory, DESCRIPTOR), revision, protocol, architecture)
    archive, layers = descriptor["archive"], descriptor["rootfsLayers"]
    archive_path = os.path.join(directory, archive["name"])
    metadata = require_trusted_file(archive_path, "the slice image archive")
    if metadata.st_size != archive["size"]:
        fail(f"{archive_path} is {metadata.st_size} bytes but the release says {archive['size']}. "
             "Reinstall the Chariox release bundle.")
    print("\t".join([descriptor["tag"], archive_path, str(archive["size"]), archive["sha256"], ",".join(layers), descriptor["imageId"]]))


def describe_download(descriptor_path, revision, protocol, architecture):
    descriptor = read_descriptor(descriptor_path, revision, protocol, architecture)
    archive = descriptor["archive"]
    url = archive.get("url")
    if not isinstance(url, str) or not DOWNLOAD_URL.fullmatch(url):
        fail(f"{descriptor_path} does not say where to download the runtime image. Reinstall the Chariox release bundle.")
    print("\t".join([descriptor["tag"], url, str(archive["size"]), archive["sha256"], ",".join(descriptor["rootfsLayers"])]))


def report(text):
    print(f"[slice-linux] progress: {text}", file=sys.stderr, flush=True)


class Progress:
    """One log line per two percent, so a client can follow bytes and percent without noise."""

    def __init__(self, label, total):
        self.label, self.total, self.reported = label, total, -PROGRESS_STEP_PERCENT

    def update(self, done):
        percent = done * 100 // self.total
        if percent >= self.reported + PROGRESS_STEP_PERCENT or (done == self.total and self.reported < 100):
            self.reported = percent
            report(f"{self.label} {done >> 20} MB of {self.total >> 20} MB ({percent}%)")


def read_archive(path, progress, sink):
    digest = hashlib.sha256()
    done = 0
    with open(path, "rb") as source:
        while True:
            chunk = source.read(CHUNK)
            if not chunk:
                break
            digest.update(chunk)
            done += len(chunk)
            if sink:
                sink.write(chunk)
            progress.update(done)
    return digest.hexdigest(), done


def verify(path, size, expected):
    digest, done = read_archive(path, Progress("Verifying the runtime image", int(size)), None)
    if done != int(size) or digest != expected:
        fail(f"{path} does not match the SHA-256 the signed release lists. Do not use it: reinstall the Chariox release bundle.")


def lock(descriptor):
    try:
        fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        report("Waiting for another slice that is getting the runtime image")
        fcntl.flock(descriptor, fcntl.LOCK_EX)


def file_size(path):
    try:
        return os.lstat(path).st_size
    except FileNotFoundError:
        return 0


def transfer(url, path, progress):
    """One curl run that continues PATH. Returns its exit code, the HTTP status and its own words."""
    protocols = "=https" if url.startswith("https:") else "=http"
    curl = subprocess.Popen(
        ["curl", "--fail", "--silent", "--show-error", "--location", "--max-redirs", "5", "--proto", protocols,
         "--proto-redir", protocols, "--connect-timeout", "15", "--speed-limit", "1024", "--speed-time", "30",
         "--continue-at", "-", "--write-out", "%{http_code}", "--output", path, url],
        stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    before = file_size(path)
    while curl.poll() is None:
        done = file_size(path)
        if done > before:
            progress.update(done)
        time.sleep(0.25)
    status, words = curl.communicate()
    return curl.returncode, int(status) if status.isdigit() else 0, words.strip()


def download(url, path, size, expected):
    directory, name, host = os.path.dirname(path), os.path.basename(path), urlsplit(url).hostname
    # What another release left unfinished is of no use any more.
    for other in os.listdir(directory):
        if other.endswith(".tar.gz") and other != name:
            os.remove(os.path.join(directory, other))
    missing, free = size - file_size(path), shutil.disk_usage(directory).free
    if missing > free:
        note(f"the download goes to {directory}")
        fail(f"The runtime image needs {missing >> 20} MB of free disk space for its download, but only {free >> 20} MB are free. "
             "Free some space and start the slice again.")
    progress = Progress("Downloading the runtime image", size)
    progress.update(file_size(path))
    idle = 0
    while file_size(path) < size:
        before = file_size(path)
        code, status, words = transfer(url, path, progress)
        done = file_size(path)
        if code:
            note(f"downloading {url} ended with curl code {code}, HTTP {status}: {words}")
        if code == CURL_CANNOT_CONTINUE:
            os.remove(path)
        elif code == CURL_CANNOT_WRITE:
            fail("The download of the runtime image could not be written to this machine's disk. "
                 "Free some space and start the slice again.")
        elif 400 <= status < 500 and status not in (408, 429):
            fail(f"{host} answered {status} for this release's runtime image. "
                 "Try again later, or install the current Chariox release.")
        idle = 0 if done > before else idle + 1
        if idle == IDLE_TRIES:
            fail(f"The runtime image could not be downloaded from {host}. Check this machine's internet connection, then start "
                 f"the slice again: the download continues after {done >> 20} MB of {size >> 20} MB.")
        if done < size:
            report(f"Waiting for the connection to {host}, {done >> 20} MB of {size >> 20} MB are here")
            progress.reported = -PROGRESS_STEP_PERCENT
            time.sleep(min(2 ** idle, 8))
    progress.update(file_size(path))
    digest, done = read_archive(path, Progress("Verifying the runtime image", size), None)
    if done != size or digest != expected:
        os.remove(path)
        note(f"expected {size} bytes with SHA-256 {expected}, got {done} bytes with {digest}")
        fail("The downloaded runtime image does not match the signed release and was removed. "
             "Start the slice again to download it once more.")


def stream(path):
    read_archive(path, Progress("Loading the runtime image", os.lstat(path).st_size), sys.stdout.buffer)
    sys.stdout.buffer.flush()


def main(argv):
    if len(argv) == 5 and argv[0] == "describe":
        describe(argv[1], argv[2], argv[3], argv[4])
    elif len(argv) == 5 and argv[0] == "describe-download":
        describe_download(argv[1], argv[2], argv[3], argv[4])
    elif len(argv) == 2 and argv[0] == "lock":
        lock(int(argv[1]))
    elif len(argv) == 5 and argv[0] == "download":
        download(argv[1], argv[2], int(argv[3]), argv[4])
    elif len(argv) == 4 and argv[0] == "verify":
        verify(argv[1], argv[2], argv[3])
    elif len(argv) == 2 and argv[0] == "stream":
        stream(argv[1])
    else:
        fail("usage: released-slice-image.py describe DIR REVISION PROTOCOL ARCH | describe-download DESCRIPTOR REVISION PROTOCOL ARCH"
             " | lock DESCRIPTOR_NUMBER | download URL ARCHIVE SIZE SHA256 | verify ARCHIVE SIZE SHA256 | stream ARCHIVE")


if __name__ == "__main__":
    main(sys.argv[1:])
