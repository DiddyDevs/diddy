import unittest

from ci_passed import problems


def needs(rust="true", lint="true", dependencies="true", changes="success", **results):
    jobs = {
        "changes": {
            "result": changes,
            "outputs": {"rust": rust, "workflows": lint, "dependencies": dependencies},
        }
    }
    for job in ("checks", "workflows", "release-inputs", "deny"):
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
        self.assertEqual(problems(needs(rust="false", **skipped)), [])
        documentation = needs(rust="false", lint="false", workflows="skipped", **skipped)
        self.assertEqual(problems(documentation), [])

    def test_a_job_that_ran_unneeded_still_has_to_succeed(self):
        self.assertEqual(len(problems(needs(rust="false", checks="abandoned"))), 1)

    def test_a_missing_decision_lets_nothing_through(self):
        jobs = ("checks", "workflows", "release_inputs", "deny")
        skipped = dict.fromkeys(jobs, "skipped")
        for result in ("skipped", "failure", "cancelled", "abandoned"):
            with self.subTest(result=result):
                self.assertEqual(
                    problems(needs(changes=result, **skipped)),
                    [f"changes: {result}, it has to succeed"],
                )
        # It ran but said nothing.
        self.assertEqual(len(problems(needs(rust="", checks="skipped"))), 1)
        self.assertEqual(problems({}), ["changes: None, it has to succeed"])

    def test_a_job_the_rule_does_not_know_has_to_succeed(self):
        jobs = needs(rust="false")
        jobs["new"] = {"result": "skipped"}
        self.assertEqual(problems(jobs), ["new: skipped, it has to succeed"])


if __name__ == "__main__":
    unittest.main()
