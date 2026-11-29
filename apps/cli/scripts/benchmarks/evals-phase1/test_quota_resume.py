"""MP-08 / MP-10 / MP-11: archive quota admission only, never rerun scored work."""
import json
import subprocess
from pathlib import Path
import tempfile
import unittest
from swe_campaign import archive_unsettled_attempt

class QuotaResumeTests(unittest.TestCase):
    def test_exhausted_clean_attempt_is_preserved_and_new_attempt_can_run(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory); result=root/'task.json'
            result.write_text(json.dumps({'status':'quota_exhausted','cleanup_complete':True}))
            evidence=root/'task.evidence';evidence.mkdir();(evidence/'screen.txt').write_text('quota')
            self.assertTrue(archive_unsettled_attempt(result,root/'task.prediction.jsonl'))
            self.assertFalse(result.exists());self.assertFalse(evidence.exists())
            self.assertEqual(len(list((root/'quota-attempts').rglob('task.json'))),1)
            self.assertFalse(archive_unsettled_attempt(result,root/'task.prediction.jsonl'))

    def test_unsubmitted_clean_checkout_is_reused_and_submitted_checkout_is_preserved(self):
        for submitted, matches in [(False, True), (True, True), (False, False)]:
            with tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                workspace = root / 'workspace'
                subprocess.run(['git', 'init', '-q', str(workspace)], check=True)
                subprocess.run(['git', '-C', str(workspace), '-c', 'user.name=Test', '-c', 'user.email=test@example.invalid',
                                'commit', '--allow-empty', '-qm', 'baseline'], check=True)
                base = subprocess.check_output(['git', '-C', str(workspace), 'rev-parse', 'HEAD'], text=True).strip()
                result = root / 'task.json'
                measurement = {'status': 'failed', 'cleanup_complete': True}
                if submitted:
                    measurement['prompt_id'] = 'prompt'
                result.write_text(json.dumps(measurement))
                self.assertTrue(archive_unsettled_attempt(result, root / 'prediction', workspace, base if matches else '0' * 40))
                self.assertEqual(workspace.exists(), not submitted and matches)
                self.assertEqual(len(list((root / 'unsettled-attempts').rglob('task.json'))), 1)
                if submitted or not matches:
                    self.assertEqual(len(list((root / 'unsettled-attempts').rglob('.git'))), 1)

    def test_ignored_additions_are_archived_instead_of_reused(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);workspace=root/'workspace'
            subprocess.run(['git','init','-q',str(workspace)],check=True)
            (workspace/'.gitignore').write_text('generated-module/\n')
            subprocess.run(['git','-C',str(workspace),'add','.gitignore'],check=True)
            subprocess.run(['git','-C',str(workspace),'-c','user.name=Test','-c','user.email=test@example.invalid',
                            'commit','-qm','baseline'],check=True)
            base=subprocess.check_output(['git','-C',str(workspace),'rev-parse','HEAD'],text=True).strip()
            (workspace/'generated-module').mkdir();(workspace/'generated-module/state.txt').write_text('retained')
            result=root/'task.json';result.write_text(json.dumps({'status':'failed','cleanup_complete':True}))
            self.assertTrue(archive_unsettled_attempt(result,root/'prediction',workspace,base))
            self.assertFalse(workspace.exists())
            retained=list((root/'unsettled-attempts').rglob('state.txt'))
            self.assertEqual(len(retained),1);self.assertEqual(retained[0].read_text(),'retained')

    def test_completed_or_unclean_attempt_is_not_overwritten(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);result=root/'task.json';prediction=root/'task.prediction.jsonl'
            result.write_text(json.dumps({'status':'provider_failed','cleanup_complete':True,'provider_turn_settled':True,'session_id':'s','agent_id':'a','prompt_id':'p','usage':None}))
            self.assertFalse(archive_unsettled_attempt(result,prediction));self.assertTrue(result.exists())
            result.write_text(json.dumps({'status':'quota_exhausted','cleanup_complete':False}))
            with self.assertRaises(RuntimeError):archive_unsettled_attempt(result,prediction)
            self.assertTrue(result.exists())
