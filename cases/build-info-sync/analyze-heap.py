#!/usr/bin/env python3
"""Compare V8 heap snapshots across the three BuildInfo implementations."""

import argparse
import gc
import json
from collections import defaultdict
from pathlib import Path


def summarize_snapshot(path: Path):
    data = json.loads(path.read_text())
    meta = data['snapshot']['meta']
    nodes, strings = data['nodes'], data['strings']
    nf = meta['node_fields']
    ns = len(nf)
    nt, nn, nz = nf.index('type'), nf.index('name'), nf.index('self_size')
    node_types = meta['node_types'][nt]
    count = len(nodes) // ns

    types = defaultdict(lambda: [0, 0])
    groups = defaultdict(lambda: [0, 0])
    interesting = defaultdict(lambda: [0, 0])
    interesting_names = {
        'KnownBuildInfo',
        'NormalModule',
        'Proxy',
        'JSProxy',
        'WeakMap',
        'Set',
        'Object',
        'Array',
        'system / EphemeronHashTable',
        'system / OrderedHashSet',
        'system / DescriptorArray',
        'system / PropertyArray',
        'system / NameDictionary',
        'system / Map',
    }

    for index in range(count):
        base = index * ns
        kind = node_types[nodes[base + nt]]
        name = strings[nodes[base + nn]]
        size = nodes[base + nz]
        types[kind][0] += 1
        types[kind][1] += size

        group_name = name
        if kind in ('string', 'concatenated string', 'sliced string'):
            length = len(name)
            group_name = (
                'length < 128' if length < 128
                else 'length 128..1023' if length < 1024
                else 'length 1024..8191' if length < 8192
                else 'length >= 8192'
            )
        groups[(kind, group_name)][0] += 1
        groups[(kind, group_name)][1] += size

        if name in interesting_names or 'Proxy' in name or 'BuildInfo' in name or 'Ephemeron' in name:
            if kind not in ('string', 'code', 'concatenated string', 'sliced string'):
                interesting[(kind, name)][0] += 1
                interesting[(kind, name)][1] += size

    return {
        'nodeCount': count,
        'totalNodeSelfSize': sum(v[1] for v in types.values()),
        'types': {k: {'count': v[0], 'selfSize': v[1]} for k, v in sorted(types.items())},
        'interesting': [
            {'type': k[0], 'name': k[1], 'count': v[0], 'selfSize': v[1]}
            for k, v in sorted(interesting.items(), key=lambda item: item[1][1], reverse=True)
        ],
        'topGroups': [
            {'type': k[0], 'name': k[1], 'count': v[0], 'selfSize': v[1]}
            for k, v in sorted(groups.items(), key=lambda item: item[1][1], reverse=True)[:30]
        ],
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('heaps_dir', type=Path)
    parser.add_argument('--scenario', default='early-cache-sync')
    parser.add_argument('--versions', default='extras,simple,proxy')
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()

    versions = args.versions.split(',')
    summaries = {}
    for version in versions:
        snap = args.heaps_dir / f'{args.scenario}-{version}.heapsnapshot'
        print(f'Analyzing {snap.name}...', flush=True)
        summaries[version] = summarize_snapshot(snap)
        gc.collect()

    args.output.write_text(json.dumps(summaries, indent=2) + '\n')
    print(f'Wrote {args.output}')


if __name__ == '__main__':
    main()
