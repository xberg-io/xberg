#!/usr/bin/env python3
"""Peak and settled RSS of `xberg serve` after many async image jobs, and GET /v2/jobs/{id} latency.

usage: api-job-store-rss.py XBERG_BINARY IMAGE [IMAGE...] [--jobs 200] [--polls 20] [--port 8765]

Starts the server, submits --jobs POST /v2/extract-async requests (cycling through the images),
waits for every job to complete, then reads each job --polls times. Prints the server RSS before
the first submission, after the jobs finished and after the reads, and the GET p50/p95. Run it
with nothing else compiling. The binary needs the `api` feature.
"""

from __future__ import annotations

import argparse
import http.client
import json
import mimetypes
import subprocess
import sys
import time
import uuid
from pathlib import Path

TERMINAL_STATES = ("completed", "failed", "cancelled")
BAD_REQUEST = 400
TOO_MANY_REQUESTS = 429


def rss_kib(pid: int) -> int:
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True, check=True)
    return int(out.stdout.strip())


def multipart(path: Path) -> tuple[bytes, str]:
    boundary = uuid.uuid4().hex
    mime = mimetypes.guess_type(path.name)[0] or "application/octet-stream"
    head = (
        f'--{boundary}\r\nContent-Disposition: form-data; name="files"; filename="{path.name}"\r\n'
        f"Content-Type: {mime}\r\n\r\n"
    ).encode()
    return head + path.read_bytes() + f"\r\n--{boundary}--\r\n".encode(), f"multipart/form-data; boundary={boundary}"


def request_json(port: int, path: str, data: bytes | None = None, content_type: str = "") -> tuple[int, dict]:
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=600)
    try:
        headers = {"Content-Type": content_type} if content_type else {}
        connection.request("GET" if data is None else "POST", path, body=data, headers=headers)
        response = connection.getresponse()
        body = response.read()
        if response.status == TOO_MANY_REQUESTS:
            return response.status, {}
        if response.status >= BAD_REQUEST:
            raise SystemExit(f"{path} returned {response.status}: {body[:500]!r}")
        return response.status, json.loads(body)
    finally:
        connection.close()


JOB_RETENTION_BUDGET_SECONDS = 240


def submit(port: int, path: Path) -> str:
    body, content_type = multipart(path)
    while True:
        status, reply = request_json(port, "/v2/extract-async", body, content_type)
        if status != TOO_MANY_REQUESTS:
            return reply["job_id"]
        # The server bounds the pending and running jobs; wait for a slot.
        time.sleep(0.2)


def wait_for(port: int, job_id: str) -> str:
    while True:
        state = request_json(port, f"/v2/jobs/{job_id}")[1]["state"]
        if state in TERMINAL_STATES:
            return state
        time.sleep(0.1)


def percentile(values: list[float], fraction: float) -> float:
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(fraction * len(ordered)))]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("binary", type=Path)
    parser.add_argument("images", type=Path, nargs="+")
    parser.add_argument("--jobs", type=int, default=200)
    parser.add_argument("--polls", type=int, default=20)
    parser.add_argument("--port", type=int, default=8765)
    args = parser.parse_args()
    if args.jobs < 1 or args.polls < 1:
        parser.error("--jobs and --polls must be positive")
    missing = [str(path) for path in (args.binary, *args.images) if not path.is_file()]
    if missing:
        parser.error(f"not a file: {', '.join(missing)}")

    server = subprocess.Popen(
        [str(args.binary.resolve()), "serve", "--host", "127.0.0.1", "--port", str(args.port)],
        stdout=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + 60
        while True:
            if server.poll() is not None:
                print(f"server exited with {server.returncode}", file=sys.stderr)
                return 1
            try:
                request_json(args.port, "/health")
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.2)

        before = rss_kib(server.pid)
        job_ids = [submit(args.port, args.images[index % len(args.images)]) for index in range(args.jobs)]
        first_finished = None
        failed = []
        for job_id in job_ids:
            if wait_for(args.port, job_id) != "completed":
                failed.append(job_id)
            first_finished = first_finished or time.monotonic()
        if failed:
            print(f"{len(failed)} of {len(job_ids)} jobs did not complete", file=sys.stderr)
            return 1
        if time.monotonic() - first_finished > JOB_RETENTION_BUDGET_SECONDS:
            print("the first job may have expired (finished jobs are kept 300 s); use fewer --jobs", file=sys.stderr)
            return 1
        after_jobs = rss_kib(server.pid)

        latencies_ms: list[float] = []
        for job_id in job_ids:
            for _ in range(args.polls):
                started = time.perf_counter()
                reply = request_json(args.port, f"/v2/jobs/{job_id}")[1]
                latencies_ms.append((time.perf_counter() - started) * 1000)
                if reply.get("result") is None:
                    print(f"job {job_id} lost its result", file=sys.stderr)
                    return 1
        after_polls = rss_kib(server.pid)
    finally:
        server.terminate()
        try:
            server.wait(timeout=30)
        except subprocess.TimeoutExpired:
            server.kill()
            server.wait()

    print(f"jobs={len(job_ids)} gets={len(latencies_ms)}")
    print(f"rss_before_kib={before}")
    print(f"rss_after_jobs_kib={after_jobs}")
    print(f"rss_after_polls_kib={after_polls}")
    print(f"get_p50_ms={percentile(latencies_ms, 0.50):.2f}")
    print(f"get_p95_ms={percentile(latencies_ms, 0.95):.2f}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
