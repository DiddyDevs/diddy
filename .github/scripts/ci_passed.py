"""Decide whether ci.yml's one required check, `CI passed`, may pass.

Reads the `needs` context of the summary job as JSON from $RESULTS. It names what may pass, never
what must fail: GitHub reported a macOS job that found no runner as `abandoned`, a result its
documentation does not list, and a list of failures let that through.
"""

import json
import os
import sys

# The output of `changes` that starts each job, as in the job's `if:`. A job that is missing here
# has to succeed.
NEEDED_BY = {
    "checks": "workflows",
    "release-inputs": "dependencies",
    "deny": "dependencies",
}


# What `changes` decides about parts of `checks`, which leave them out unless it says `true`.
PARTS = ("rust", "ios", "planted_bugs", "plugins")


def problems(needs):
    """The jobs that keep the check from passing, one line each; empty when it passes."""
    changes = needs.get("changes", {})
    if changes.get("result") != "success":
        # Without its decision every other job is skipped, which says nothing about the commit.
        return [f"changes: {changes.get('result')}, it has to succeed"]
    outputs = changes.get("outputs", {})
    # A missing word about a part would leave it out, and checks.yml would pass.
    found = [
        f"changes: no decision about {flag}"
        for flag in sorted({*PARTS, *NEEDED_BY.values()})
        if outputs.get(flag) not in ("true", "false")
    ]
    for job, need in needs.items():
        result = need.get("result")
        flag = NEEDED_BY.get(job)
        skippable = flag is not None and outputs.get(flag) == "false"
        if result != "success" and not (skippable and result == "skipped"):
            found.append(f"{job}: {result}, it has to succeed")
    return found


if __name__ == "__main__":
    needs = json.loads(os.environ["RESULTS"])
    for job, need in needs.items():
        print(f"{job}: {need['result']}")
    found = problems(needs)
    for problem in found:
        print(f"::error::{problem}")
    sys.exit(1 if found else 0)
