"""Run a synthetic checkpoint storage trace against an in-memory test double."""

import argparse
import json
from time import perf_counter_ns


class MemoryClient:
    def __init__(self, objects):
        self.objects = objects

    def put_if_absent(self, key, body):
        if key in self.objects:
            return 412, None
        self.objects[key] = bytes(memoryview(body))
        return 200, None

    def get(self, key):
        if key not in self.objects:
            return 404, None
        return 200, bytes(memoryview(self.objects[key]))


def probe(new_client):
    small = b"synthetic edit\n"
    large = b"".join(index.to_bytes(4, "big") for index in range(2**20))
    marker = b"complete\n"
    rows = []

    def observe(phase, method, key, expected_status, body=None, expected_body=None):
        is_read = body is None
        started = perf_counter_ns()
        try:
            status, received = method(key) if is_read else method(key, body)
        except OSError:
            status, received = None, None
        matches = None if expected_body is None or received is None else received == expected_body
        elapsed_ns = perf_counter_ns() - started

        received_bytes = 0 if received is None else len(received)
        if status is None or (is_read and status == 200 and received is None):
            received_bytes = None
        if status is None:
            result = "unobserved"
        elif status != expected_status:
            result = "unexpected_status"
        elif expected_body is not None and received is None:
            result = "missing_body"
        elif matches is False:
            result = "byte_mismatch"
        else:
            result = "as_expected"
        rows.append({
            "phase": phase,
            "operation": "GET" if is_read else "PUT",
            "key": key,
            "expected_status": expected_status,
            "status": status,
            "result": result,
            "elapsed_ns": elapsed_ns,
            "attempts": 1,
            "offered_body_bytes": 0 if is_read else len(body),
            "received_object_bytes": received_bytes,
            "expected_object_bytes": None if expected_body is None else len(expected_body),
            "bytes_match": matches,
        })
        return result == "as_expected"

    writer = new_client()
    for key, body in (("complete/edit", small), ("complete/payload", large)):
        if not observe("save", writer.put_if_absent, key, 200, body=body):
            return rows
    observe("save", writer.put_if_absent, "complete/marker", 200, body=marker)
    observe("duplicate", writer.put_if_absent, "complete/edit", 412, body=b"!" * len(small))
    observe("interrupt", writer.put_if_absent, "partial/payload", 200, body=large)

    reader = new_client()
    observe("inspect_partial", reader.get, "partial/marker", 404)
    observe("inspect_partial", reader.get, "partial/payload", 200, expected_body=large)
    for phase in ("first_restore", "repeat_restore"):
        reader = new_client()
        observe(phase, reader.get, "complete/marker", 200, expected_body=marker)
        observe(phase, reader.get, "complete/edit", 200, expected_body=small)
        observe(phase, reader.get, "complete/payload", 200, expected_body=large)
    return rows


def offline_report(new_client):
    rows = probe(new_client)
    return {
        "mode": "offline",
        "passed": all(row["result"] == "as_expected" for row in rows),
        "observations": rows,
        "billing": {
            "provider_observations": None,
            "estimated_cost": None,
            "required_inputs": [
                "dated pricing, region, storage class and currency",
                "billable requests by class, including retries, errors and cleanup",
                "retained bytes over time, including incomplete saves",
                "billable retrieval and transfer bytes by destination",
                "access service request and compute usage",
                "rounding, free allowances and discounts",
            ],
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.parse_args()
    objects = {}
    report = offline_report(lambda: MemoryClient(objects))
    print(json.dumps(report, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
