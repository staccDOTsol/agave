from pathlib import Path
from tempfile import TemporaryDirectory
from unittest import TestCase, main
from unittest.mock import patch

import proc_rows


class RowSamplerTests(TestCase):
    def test_btrfs_map_and_descriptor_device_numbers_can_differ(self):
        with TemporaryDirectory() as tmp:
            base = Path(tmp).resolve()
            index = base / 'index'
            index.mkdir()
            row = index / '#row (deleted)'
            row.write_bytes(bytes(8192))
            proc = base / 'proc' / '99'
            (proc / 'map_files').mkdir(parents=True)
            (proc / 'fd').mkdir()
            mapped = proc / 'map_files' / '1000-3000'
            mapped.symlink_to(row)
            (proc / 'fd' / '3').symlink_to(row)
            (proc / 'maps').write_text(f'1000-3000 rw-s 00000000 00:2f {row.stat().st_ino} {row}\n')
            (proc / 'status').write_text('FDSize: 64\n')
            (proc / 'cgroup').write_text('')
            with patch.object(proc_rows, 'Path', side_effect=lambda p: base / 'proc' if p == '/proc' else Path(p)):
                complete = proc_rows.sample(99, index, physical=True, verify_fds=True)
                self.assertTrue(complete['physical_complete'])
                self.assertTrue(complete['row_fd_and_map_inode_sets_agree'])
                self.assertEqual(complete['row_files_apparent_bytes'], 8192)
                mapped.unlink()
                raced = proc_rows.sample(99, index, physical=True, verify_fds=True)
                self.assertFalse(raced['row_fd_and_map_inode_sets_agree'])
                self.assertFalse(raced['physical_complete'])
                self.assertEqual(raced['row_map_stat_failures'], 1)


if __name__ == '__main__':
    main()
