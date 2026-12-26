import unittest

from ci_passed import problems


def needs(rust="true", lint="true", dependencies="true", changes="success", **results):
    outputs = {"rust": rust, "workflows": lint, "dependencies": dependencies}
    for part in ("ios", "planted_bugs", "plugins"):
        outputs[part] = results.get(part, "false")
    jobs = {"changes": {"result": changes, "outputs": outputs}}
    for job in ("checks", "release-inputs", "deny"):
        result = results.get(job.replace("-", "_"), "success")
        jobs[job] = {"result": result, "outputs": {}}
    return jobs


class CiPassed(unittest.TestCase):
    def test_every_job_succeeded(self):
        self.assertEqual(problems(needs()), [])

    def test_only_success_passes_for_a_needed_job(self):
        # `abandoned`: run 50958458614, a macOS job that never got a runner.
        for result in ("abandoned", "failure", "cancelled", "timed_out", "skipped", "", None):
            with self.subTest(result=result):
                self.assertEqual(
                    problems(needs(checks=result)), [f"checks: {result}, it has to succeed"]
                )

    def test_jobs_the_pull_request_does_not_need_may_be_skipped(self):
        same = {"release_inputs": "skipped", "deny": "skipped"}
        self.assertEqual(problems(needs(dependencies="false", **same)), [])
        self.assertEqual(len(problems(needs(**same))), 2)
        skipped = {"checks": "skipped", "dependencies": "false", **same}
        self.assertEqual(problems(needs(rust="false", lint="false", **skipped)), [])
        # Workflows alone: checks.yml runs, without its Rust jobs.
        self.assertEqual(len(problems(needs(rust="false", **skipped))), 1)

    def test_a_job_that_ran_unneeded_still_has_to_succeed(self):
        self.assertEqual(len(problems(needs(rust="false", lint="false", checks="abandoned"))), 1)

    def test_a_missing_decision_lets_nothing_through(self):
        jobs = ("checks", "release_inputs", "deny")
        skipped = dict.fromkeys(jobs, "skipped")
        for result in ("skipped", "failure", "cancelled", "abandoned"):
            with self.subTest(result=result):
                self.assertEqual(
                    problems(needs(changes=result, **skipped)),
                    [f"changes: {result}, it has to succeed"],
                )
        # It ran but said nothing.
        for flag in ("rust", "lint", "dependencies", "ios", "planted_bugs", "plugins"):
            with self.subTest(flag=flag):
                self.assertEqual(len(problems(needs(**{flag: ""}))), 1)
        self.assertEqual(problems({}), ["changes: None, it has to succeed"])

    def test_a_job_the_rule_does_not_know_has_to_succeed(self):
        jobs = needs(rust="false")
        jobs["new"] = {"result": "skipped"}
        self.assertEqual(problems(jobs), ["new: skipped, it has to succeed"])


if __name__ == "__main__":
    unittest.main()
