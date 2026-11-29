"""MP-08 / MP-10 / MP-11: a runner interruption before any new Harbor job resumes without retrying scored work."""
import copy
import json
from pathlib import Path
import tempfile
import unittest

from terminal_campaign import reserve_reached, resume_interrupted_campaign

GIB = 1024 ** 3


class InterruptedResumeTests(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory(prefix='chariox-evals-interrupted-test-')
        self.addCleanup(self.scratch.cleanup)
        self.output = Path(self.scratch.name)
        (self.output / 'jobs' / 'scored-job' / 'trial').mkdir(parents=True)
        self.identity = {'source_commit': 'source', 'kernel_sha256': 'kernel', 'task_ids': ['scored', 'next']}
        self.official = {
            'task_name': 'tasks/scored', 'agent_info': {'version': 'source'},
            'agent_result': {'metadata': {'chariox': {
                'source_commit': 'source', 'kernel_sha256': 'kernel', 'status': 'completed',
                'cleanup_complete': True, 'tui_usage_visible': True, 'session_id': 'session',
                'agent_id': 'agent', 'prompt_id': 'prompt',
                'usage': {'session_id': 'session', 'complete': True,
                          'input_tokens': 10, 'cached_input_tokens': 0, 'output_tokens': 1}}}},
            'verifier_result': {'rewards': {'reward': 1}},
            'exception_info': None,
        }
        (self.output / 'jobs/scored-job/trial/result.json').write_text(json.dumps(self.official))
        self.scored = {'task_id': 'scored', 'official_result': str(self.output / 'jobs/scored-job/trial/result.json'),
                       'wall_time_seconds': 1, 'cleanup': {'remaining_containers': [], 'manual_settlement': []}}
        self.campaign = {**self.identity, 'status': 'blocked', 'failure_kind': 'RuntimeError', 'finished_at': 10,
                         'tasks': [self.scored]}

    def test_interruption_without_new_job_resumes_and_is_recorded(self):
        result = resume_interrupted_campaign(copy.deepcopy(self.campaign), self.identity, self.output)
        self.assertEqual(result['status'], 'running')
        self.assertEqual(result['tasks'], [self.scored])
        self.assertEqual(result['interruptions'], [{'failure_kind': 'RuntimeError', 'finished_at': 10}])
        self.assertNotIn('failure_kind', result)
        self.assertNotIn('finished_at', result)

    def test_interruption_before_first_job_resumes_without_jobs_directory(self):
        output = self.output / 'before-first-job'
        output.mkdir()
        campaign = {**self.identity, 'status': 'blocked', 'failure_kind': 'RuntimeError',
                    'finished_at': 10, 'tasks': []}
        result = resume_interrupted_campaign(campaign, self.identity, output)
        self.assertEqual(result['status'], 'running')
        self.assertEqual(result['tasks'], [])
        self.assertEqual(result['interruptions'], [{'failure_kind': 'RuntimeError', 'finished_at': 10}])
        self.assertFalse((output / 'jobs').exists())

    def test_unaccounted_job_or_task_failure_forbids_resume(self):
        (self.output / 'jobs' / 'aborted-job').mkdir()
        with self.assertRaises(ValueError):
            resume_interrupted_campaign(copy.deepcopy(self.campaign), self.identity, self.output)
        (self.output / 'jobs' / 'aborted-job').rmdir()
        for changes in [{'first_failing_task': 'scored'}, {'failure_kind': None}, {'status': 'completed'}]:
            with self.assertRaises(ValueError):
                resume_interrupted_campaign({**copy.deepcopy(self.campaign), **changes}, self.identity, self.output)
        with self.assertRaises(ValueError):
            resume_interrupted_campaign(copy.deepcopy(self.campaign), {**self.identity, 'source_commit': 'other'}, self.output)

    def test_first_interruption_with_no_jobs_directory_can_resume(self):
        fresh = self.output / 'fresh'
        fresh.mkdir()
        campaign = {**self.identity, 'status': 'blocked', 'failure_kind': 'RuntimeError', 'tasks': []}
        result = resume_interrupted_campaign(campaign, self.identity, fresh)
        self.assertEqual(result['status'], 'running')
        self.assertEqual(result['tasks'], [])
        self.assertFalse((fresh / 'jobs').exists())
        with self.assertRaises(ValueError):
            resume_interrupted_campaign(copy.deepcopy(self.campaign), self.identity, fresh)

    def test_missing_recorded_trial_result_refuses_before_mutation(self):
        path=Path(self.scored['official_result']);path.unlink()
        original=copy.deepcopy(self.campaign)
        with self.assertRaises(ValueError):resume_interrupted_campaign(self.campaign,self.identity,self.output)
        self.assertEqual(self.campaign,original)
        path.parent.rmdir();path.parent.parent.rmdir()
        with self.assertRaises(ValueError):resume_interrupted_campaign(self.campaign,self.identity,self.output)
        self.assertEqual(self.campaign,original)

    def test_invalid_recorded_result_refuses_before_mutation(self):
        Path(self.scored['official_result']).write_text('{broken')
        original=copy.deepcopy(self.campaign)
        with self.assertRaises(ValueError):resume_interrupted_campaign(self.campaign,self.identity,self.output)
        self.assertEqual(self.campaign,original)

    def test_empty_or_swapped_recorded_result_refuses_before_mutation(self):
        for official in [{}, {**self.official, 'task_name': 'tasks/next'},
                         {**self.official, 'agent_info': {'version': 'other'}}]:
            with self.subTest(official=official):
                Path(self.scored['official_result']).write_text(json.dumps(official))
                campaign = copy.deepcopy(self.campaign)
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)

    def test_recorded_runtime_identity_refuses_before_mutation(self):
        for field in ['source_commit', 'kernel_sha256']:
            with self.subTest(field=field):
                official = copy.deepcopy(self.official)
                official['agent_result']['metadata']['chariox'][field] = 'other'
                Path(self.scored['official_result']).write_text(json.dumps(official))
                campaign = copy.deepcopy(self.campaign)
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)

    def test_every_recorded_attempt_checks_task_identity_before_mutation(self):
        for group in ['admission_attempts', 'quota_attempts', 'setup_attempts']:
            with self.subTest(group=group):
                campaign = {**copy.deepcopy(self.campaign), 'tasks': [], group: [self.scored]}
                official = self.archived_result(group)
                Path(self.scored['official_result']).write_text(json.dumps(official))
                resumed = resume_interrupted_campaign(copy.deepcopy(campaign), self.identity, self.output)
                self.assertEqual(resumed[group], [self.scored])
                Path(self.scored['official_result']).write_text(json.dumps({**official, 'task_name': 'tasks/next'}))
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)

    def archived_result(self, group):
        official = copy.deepcopy(self.official)
        official.update(agent_execution=None, verifier=None, verifier_result=None)
        official['exception_info'] = {'exception_type': 'RuntimeError', 'exception_message':
            'MP-08 / MP-10: task runner dependencies unavailable' if group == 'setup_attempts' else
            'MP-08 / MP-10: Chariox task did not settle; retain failed task in campaign ledger'}
        metadata = official['agent_result']['metadata']['chariox']
        metadata.update(status='quota_exhausted' if group == 'quota_attempts' else 'failed', usage=None)
        metadata.pop('prompt_id')
        metadata['first_failing_seam'] = 'profile_link'
        if group == 'setup_attempts':
            official['agent_result'] = None
        return official

    def test_retained_tasks_require_settlement_and_verifier_before_mutation(self):
        metadata = self.official['agent_result']['metadata']['chariox']
        variants = [
            {**self.official, 'agent_result': {'metadata': {'chariox': {
                'source_commit': 'source', 'kernel_sha256': 'kernel'}}}},
            *[{**self.official, 'agent_result': {'metadata': {'chariox': {**metadata, **changes}}}}
              for changes in [{'cleanup_complete': False}, {'cleanup_complete': None},
                              {'tui_usage_visible': False}, {'status': 'running'}, {'usage': None}]],
            *[{**self.official, 'verifier_result': value}
              for value in [None, {}, {'rewards': {}}, {'rewards': {'reward': None}},
                            {'rewards': {'reward': '1'}}]],
            {**self.official, 'exception_info': {'exception_type': 'RuntimeError'}},
        ]
        for official in variants:
            with self.subTest(official=official):
                Path(self.scored['official_result']).write_text(json.dumps(official))
                campaign = copy.deepcopy(self.campaign)
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)
        Path(self.scored['official_result']).write_text(json.dumps(self.official))
        for changes in [{'cleanup': {'remaining_containers': ['owned']}},
                        {'cleanup': {'remaining_containers': [], 'manual_settlement': [{'removed_containers': ['owned']}] }},
                        {'wall_time_seconds': None}]:
            with self.subTest(changes=changes):
                campaign = copy.deepcopy(self.campaign)
                campaign['tasks'][0].update(changes)
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)

    def test_settled_provider_failure_with_unknown_usage_remains_reportable(self):
        official = copy.deepcopy(self.official)
        official['agent_result']['metadata']['chariox'].update(
            status='provider_failed', provider_turn_settled=True, usage=None)
        official['verifier_result']['rewards']['reward'] = 0
        Path(self.scored['official_result']).write_text(json.dumps(official))
        resumed = resume_interrupted_campaign(copy.deepcopy(self.campaign), self.identity, self.output)
        self.assertEqual(resumed['tasks'], [self.scored])

    def test_archived_attempts_must_retain_their_own_failure_classification(self):
        for group in ['admission_attempts', 'quota_attempts', 'setup_attempts']:
            with self.subTest(group=group):
                Path(self.scored['official_result']).write_text(json.dumps(self.official))
                campaign = {**copy.deepcopy(self.campaign), 'tasks': [], group: [self.scored]}
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)

    def test_every_retained_row_requires_a_finite_nonnegative_duration(self):
        missing = object()
        for group in ['tasks', 'admission_attempts', 'quota_attempts', 'setup_attempts']:
            official = self.official if group == 'tasks' else self.archived_result(group)
            Path(self.scored['official_result']).write_text(json.dumps(official))
            for duration in [missing, None, -1, float('inf'), float('-inf'), float('nan'), '1', True]:
                with self.subTest(group=group, duration=duration):
                    campaign = {**copy.deepcopy(self.campaign), 'tasks': [], group: [copy.deepcopy(self.scored)]}
                    if duration is missing:
                        campaign[group][0].pop('wall_time_seconds')
                    else:
                        campaign[group][0]['wall_time_seconds'] = duration
                    original = copy.deepcopy(campaign)
                    with self.assertRaises(ValueError):
                        resume_interrupted_campaign(campaign, self.identity, self.output)
                    self.assertEqual(campaign, original)
            for duration in [0, 1.25]:
                with self.subTest(group=group, duration=duration):
                    campaign = {**copy.deepcopy(self.campaign), 'tasks': [], group: [copy.deepcopy(self.scored)]}
                    campaign[group][0]['wall_time_seconds'] = duration
                    resumed = resume_interrupted_campaign(campaign, self.identity, self.output)
                    self.assertEqual(resumed[group][0]['wall_time_seconds'], duration)

    def test_retained_tasks_require_nonempty_runtime_metadata_before_mutation(self):
        for agent_result in [None, {}, {'metadata': {}}, {'metadata': {'chariox': None}},
                             {'metadata': {'chariox': {}}}]:
            with self.subTest(agent_result=agent_result):
                official = {**self.official, 'agent_result': agent_result}
                Path(self.scored['official_result']).write_text(json.dumps(official))
                campaign = copy.deepcopy(self.campaign)
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)

    def test_only_archived_pre_execution_setup_failure_can_omit_metadata(self):
        official = {
            'task_name': 'tasks/scored', 'agent_info': {'version': 'source'},
            'exception_info': {'exception_type': 'RuntimeError',
                'exception_message': 'MP-08 / MP-10: task runner dependencies unavailable'},
            'agent_execution': None, 'verifier': None, 'verifier_result': None,
            'agent_result': None,
        }
        Path(self.scored['official_result']).write_text(json.dumps(official))
        campaign = {**copy.deepcopy(self.campaign), 'tasks': [], 'setup_attempts': [self.scored]}
        resumed = resume_interrupted_campaign(copy.deepcopy(campaign), self.identity, self.output)
        self.assertEqual(resumed['setup_attempts'], [self.scored])
        for changes in [{'agent_execution': {}}, {'verifier_result': {}},
                        {'agent_result': {'metadata': {'chariox': {}}}},
                        {'exception_info': {'exception_type': 'RuntimeError', 'exception_message': 'other'}}]:
            with self.subTest(changes=changes):
                Path(self.scored['official_result']).write_text(json.dumps({**official, **changes}))
                original = copy.deepcopy(campaign)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(campaign, self.identity, self.output)
                self.assertEqual(campaign, original)
        Path(self.scored['official_result']).write_text(json.dumps(official))
        for group in ['tasks', 'admission_attempts', 'quota_attempts']:
            with self.subTest(group=group):
                candidate = {**copy.deepcopy(self.campaign), 'tasks': [], group: [self.scored]}
                original = copy.deepcopy(candidate)
                with self.assertRaises(ValueError):
                    resume_interrupted_campaign(candidate, self.identity, self.output)
                self.assertEqual(candidate, original)

    def test_reserve_stops_only_started_harbor_job(self):
        low = {'mem_available_bytes': 7 * GIB, 'root_free_bytes': 80 * GIB}
        self.assertFalse(reserve_reached(low, started=False))
        self.assertTrue(reserve_reached(low, started=True))
        self.assertTrue(reserve_reached({'mem_available_bytes': 20 * GIB, 'root_free_bytes': 14 * GIB}, started=True))
        self.assertFalse(reserve_reached({'mem_available_bytes': 20 * GIB, 'root_free_bytes': 80 * GIB}, started=True))


if __name__ == '__main__':
    unittest.main()
