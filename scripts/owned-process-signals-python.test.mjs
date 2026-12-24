// MP-11: Python guard joins the same CI Node entry; no destructive invalid signal is sent.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { test } from 'node:test'
import { fileURLToPath } from 'node:url'

test('MP-11 Python invalid, foreign, reused and live owned-group regressions', () => {
  const root = fileURLToPath(new URL('../apps/kernel/slice-linux-docker/', import.meta.url))
  const output = execFileSync('python3', ['-B', '-c', `
import os,sys,time,unittest,subprocess,signal
from pathlib import Path
from unittest import mock
sys.path.insert(0,sys.argv[1])
from owned_process_signals import OwnedProcesses
class GuardTests(unittest.TestCase):
    def fixture(self):
        rows=[dict(pid=50,ppid=9,pgid=50,start='old')]
        sent=[]
        guard=OwnedProcesses(snapshot=lambda:rows,send_group=lambda *args:sent.append(args),send_pid=lambda *args:sent.append(args))
        launch=guard.record(50)
        guard.fixture_launch=launch
        return rows,sent,guard
    def test_invalid(self):
        for pid in [0,1,-1,-2,None,float('nan'),float('inf'),1.5,'50',True]:
            rows,sent,g=self.fixture()
            for method in [g.record,lambda pid:g.group(pid,signal.SIGTERM),lambda pid:g.pid(pid,signal.SIGTERM)]:
                with self.assertRaises(ValueError):method(pid)
            self.assertEqual(sent,[])
    def test_foreign(self):
        rows,sent,g=self.fixture();rows.append(dict(pid=90,ppid=9,pgid=50,start='foreign'))
        with self.assertRaises(ValueError):g.group(g.fixture_launch,signal.SIGTERM)
        self.assertEqual(sent,[])
    def test_reuse(self):
        rows,sent,g=self.fixture();rows[0]['start']='reused'
        with self.assertRaises(ValueError):g.group(g.fixture_launch,signal.SIGTERM)
        self.assertEqual(sent,[])
    def test_exit(self):
        rows,sent,g=self.fixture();rows.append(dict(pid=51,ppid=50,pgid=50,start='child'));g.refresh()
        rows[:]=[dict(pid=51,ppid=1,pgid=50,start='child')];self.assertTrue(g.group(g.fixture_launch,signal.SIGKILL))
        rows[0]['start']='reused'
        with self.assertRaises(ValueError):g.group(g.fixture_launch,signal.SIGKILL)
        self.assertEqual(len(sent),1)
    def test_numeric_replacement(self):
        rows,sent,g=self.fixture();old=g.fixture_launch
        rows.clear();g.refresh();rows.append(dict(pid=50,ppid=9,pgid=50,start='fresh'))
        fresh=g.record(50,fresh_launch=True)
        with self.assertRaises(ValueError):g.group(50,signal.SIGTERM)
        with self.assertRaises(ValueError):g.group(old,signal.SIGTERM)
        self.assertEqual(sent,[]);self.assertTrue(g.group(fresh,signal.SIGTERM))
    def test_subgroup(self):
        rows,sent,g=self.fixture();rows.append(dict(pid=51,ppid=50,pgid=51,start='child'));g.refresh()
        rows[:]=[dict(pid=51,ppid=1,pgid=51,start='child')]
        self.assertTrue(g.group(g.fixture_launch,signal.SIGTERM,pgid=51))
        rows.append(dict(pid=52,ppid=9,pgid=51,start='foreign'))
        with self.assertRaises(ValueError):g.group(g.fixture_launch,signal.SIGKILL,pgid=51)
        self.assertEqual(len(sent),1)
    def test_bsd_zero_session(self):
        for session in ['0','0x0']:
            rows=[dict(pid=50,ppid=9,pgid=50,start='root',session=session),dict(pid=51,ppid=50,pgid=51,start='child',session=session),dict(pid=90,ppid=1,pgid=90,start='foreign',session=session)]
            sent=[]
            g=OwnedProcesses(snapshot=lambda:rows,send_group=lambda *args:sent.append(args))
            launch=g.record(50)
            self.assertEqual(sorted(g.owned),[50,51])
            self.assertTrue(g.group(launch,signal.SIGTERM,pgid=51))
            with self.assertRaises(ValueError):g.group(launch,signal.SIGTERM,pgid=90)
            self.assertEqual(sent,[(51,signal.SIGTERM)])
    def test_live(self):
        child=subprocess.Popen([sys.executable,'-c','import time;time.sleep(10)'],start_new_session=True)
        g=OwnedProcesses();launch=g.record(child.pid)
        try:self.assertTrue(g.group(launch,signal.SIGTERM));child.wait(timeout=3)
        finally:
            if child.poll() is None:g.group(launch,signal.SIGKILL);child.wait(timeout=3)
            g.close()
        self.assertFalse(g.group(launch,signal.SIGKILL))
    @unittest.skipUnless(sys.platform=='linux','reads /proc')
    def test_row_1978_a_fresh_launch_reads_one_process_and_later_all(self):
        lists=[];iterdir=Path.iterdir
        def listed(path):lists.append(str(path));return iterdir(path)
        with mock.patch.object(Path,'iterdir',listed):
            child=subprocess.Popen(['/bin/sh','-c','setsid sleep 10 & wait'],start_new_session=True)
            g=OwnedProcesses();launch=g.record(child.pid,fresh_launch=True)
            try:
                self.assertEqual(lists,[])
                # The next reading finds what it started, also in a session of its own.
                deadline=time.monotonic()+5
                while True:
                    left=[row['pid'] for row in g.refresh() if row['pid'] in g.owned and row['sid']!=child.pid]
                    if left or time.monotonic()>deadline:break
                self.assertEqual(len(left),1)
                self.assertNotIn(os.getpid(),g.owned)
                self.assertTrue(g.group(launch,signal.SIGKILL,pgid=left[0]))
                self.assertIn('/proc',lists)
            finally:
                g.group(launch,signal.SIGKILL);child.wait(timeout=3)
unittest.main(argv=['guard-tests'],verbosity=2)
`, root], { encoding: 'utf8', timeout: 10_000, stdio: ['ignore', 'pipe', 'pipe'] })
  assert.equal(output, '')
})
