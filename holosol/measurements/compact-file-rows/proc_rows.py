#!/usr/bin/env python3
"""Sample compact-file VMAs and Linux process/cgroup accounting without reading process memory."""
import argparse
import json
import os
from pathlib import Path
import time


def sample(pid, directory, physical=False, verify_fds=False):
    proc = Path('/proc') / str(pid)
    fd_path = proc / 'fd'
    prefix = str(Path(directory).resolve()).rstrip('/') + '/'
    status = {}
    for line in (proc / 'status').read_text().splitlines():
        name, _, value = line.partition(':')
        if name in ('VmPTE', 'VmHWM', 'RssFile', 'RssAnon', 'VmRSS'):
            status[name + '_bytes'] = int(value.split()[0]) * 1024
        elif name == 'FDSize':
            status['fd_table_capacity'] = int(value.strip())
    rows = {}
    matching_vmas = 0
    for line in (proc / 'maps').read_text().splitlines():
        fields = line.split(maxsplit=5)
        if len(fields) != 6:
            continue
        bounds, _, offset, dev, ino, path = fields
        if not path.startswith(prefix) or not path.endswith(' (deleted)'):
            continue
        inode = int(ino)
        if not inode:
            continue
        major, minor = (int(v, 16) for v in dev.split(':'))
        ident = (os.makedev(major, minor), inode)
        start, end = (int(v, 16) for v in bounds.split('-'))
        matching_vmas += 1
        extent = int(offset, 16) + end - start
        prev = rows.get(ident)
        if prev is None or extent > prev[0]:
            rows[ident] = (extent, bounds)
    fd_count = fd_path.stat().st_size
    method = 'proc-directory-stat'
    if not fd_count:
        with os.scandir(fd_path) as entries:
            fd_count = sum(1 for _ in entries)
        method = 'proc-directory-enumeration'
    result = {
        'unix': time.time(), 'pid': pid, 'open_fds': fd_count, 'open_fds_method': method,
        'mapped_row_inodes': len(rows), 'row_vmas': matching_vmas,
        'row_mapped_capacity_bytes': sum(r[0] for r in rows.values()), **status,
    }
    blocks = {}
    mapped_vfs_inodes = set()
    failure = 0
    if physical or verify_fds:
        # Btrfs can print the filesystem's internal device in /proc/<pid>/maps,
        # while stat(2) on the same file returns a subvolume-specific device.
        # Resolve a mapping to its actual VFS identity before joining with FDs.
        for (_, inode), (_, bounds) in rows.items():
            try:
                s = (proc / 'map_files' / bounds).stat()
            except (PermissionError, FileNotFoundError):
                failure += 1
                continue
            if s.st_ino != inode:
                failure += 1
                continue
            ident = (s.st_dev, s.st_ino)
            mapped_vfs_inodes.add(ident)
            if physical:
                blocks[ident] = (s.st_size, s.st_blocks * 512)
        result['row_map_stat_failures'] = failure
    if verify_fds:
        actual = set()
        count = 0
        with os.scandir(fd_path) as entries:
            for e in entries:
                try:
                    name = os.readlink(e.path)
                    if not name.startswith(prefix) or not name.endswith(' (deleted)'):
                        continue
                    s = os.stat(e.path)
                except (FileNotFoundError, PermissionError):
                    continue
                ident = (s.st_dev, s.st_ino)
                actual.add(ident)
                count += 1
                if physical and ident in mapped_vfs_inodes:
                    blocks[ident] = (s.st_size, s.st_blocks * 512)
        result.update(row_open_fds=count, row_fd_inodes=len(actual),
                      row_fd_and_map_inode_sets_agree=(not failure and actual == mapped_vfs_inodes))
    if physical:
        result.update(physical_row_inodes_sampled=len(blocks),
                      row_files_apparent_bytes=sum(r[0] for r in blocks.values()),
                      row_files_allocated_bytes=sum(r[1] for r in blocks.values()),
                      physical_complete=(not failure and len(blocks)==len(rows)))
    cgroup = next((line[3:] for line in (proc / 'cgroup').read_text().splitlines()
                  if line.startswith('0::')), None)
    if cgroup is not None:
        group = Path('/sys/fs/cgroup') / cgroup.lstrip('/')
        try:
            items = dict(line.split() for line in (group / 'memory.stat').read_text().splitlines())
            result['cgroup_bytes'] = {name:int(items[name]) for name in (
                'anon','file','kernel','pagetables','slab','file_mapped','file_dirty',
            ) if name in items}
        except FileNotFoundError:
            pass
    return result


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('pid',type=int)
    p.add_argument('index_directory')
    p.add_argument('--physical',action='store_true',help='stat one mapped file per row inode')
    p.add_argument('--verify-fds',action='store_true',help='walk all FD symlinks and verify row inode accounting')
    a=p.parse_args()
    print(json.dumps(sample(a.pid,a.index_directory,a.physical,a.verify_fds),sort_keys=True))
