"""Derive a review queue from owner records. Run with --write to refresh."""
import argparse
import json
import re
from pathlib import Path
import yaml

ROOT = Path(__file__).resolve().parents[1]
D = ROOT / 'docs'
S = D / 'schemas'
OUT = D / 'IMPLEMENTATION-QUEUE.md'


def read(p):
    return p.read_text(encoding='utf-8')


def load(p):
    return json.loads(read(p))


def generate():
    sections = {}
    later = []
    seen = set()

    def row(group, key, detail, deferred=False):
        if key in seen:
            raise ValueError(f'Duplicate key {key}')
        seen.add(key)
        dest = later if deferred else sections.setdefault(group, [])
        dest.append(f'- **{key}** {detail.strip()}')

    specs = sorted((ROOT / 'specs').glob('0*/TASKS.md'))
    for path in specs:
        feature = path.parent.name[:3]
        source = '../' + path.relative_to(ROOT).as_posix()
        heads = re.split(r'(?m)^## ', read(path))[1:]
        tasks = 0
        for block in heads:
            title = block.splitlines()[0]
            match = re.match(r'(\d{3}-T\d+\w*)\b', title)
            if not match:
                if re.match(r'\d{3}-T', title):
                    raise ValueError(title)
                continue
            key = match[1]
            assert key.startswith(feature + '-')
            tasks += 1
            state = re.search(r'(?mi)^- \*\*Status:\*\* *(.+)$', block)
            label = state[1].split(' - ')[0].split(';')[0][:60] if state else 'Read owner status'
            if 'part DEFERRED' in label:
                row('Split holds', key + '/Windows', 'Hold Windows portion. See ' + source, True)
                label = 'Only non-Windows portion'
            action = 'Retain evidence' if label.startswith('VERIFIED') else 'Verify or finish'
            row('Package ' + feature, key,
                f'{action} [{feature} task]({source}) / {label} / ' +
                title[len(key):].lstrip(' -\u2014\u2013'), feature == '013' or label.upper().startswith('DEFERRED'))
        if not tasks:
            raise ValueError(path)
    package_count = sum(bool(re.fullmatch(r'\d{3}-T\d+\w*', key)) for key in seen)
    cross = read(D / 'UPGRADE-CROSSWALK-2026-12.md')
    for line in cross.splitlines():
        if not line.startswith(('- [ ] **', '- [x] **', '- [X] **')):
            continue
        m = re.fullmatch(r'- \[(.)\] \*\*(\w+)\*\* (\w+) \u00b7 (\d+) \u00b7 stage (\d+) \u00b7 (.+)', line)
        if not m:
            raise ValueError(line)
        mark, key, work, owner, stage, title = m.groups()
        hold = owner == '013' or key in {'UI11', 'AR13', 'AU07', 'AU16'}
        if key == 'A12':
            title = 'Interactive, headless and scheduled profiles. Remote portion held for 021.'
        row('Upgrade checks', key, f'{work} / {owner} / stage {stage} / {title}' +
            (' (revalidate evidence)' if mark.strip() else ''), hold)
    for key, owner, work in re.findall(r'(?m)^\| (EXT-\d+) \| (.*?) \| (.*?) \|', read(D / 'V1-DESIGN-INPUTS.md')):
        if key == 'EXT-22':
            row('Split holds', 'EXT-22/identity', 'Dedicated email identities', True)
            work = work.split('. ', 1)[1]
        row('Research decisions', key, owner + ' / ' + work, key in {'EXT-25','EXT-28','EXT-30'})
    for filename in ['DESIGN-REVIEW-HLD', 'USER-EXPERIENCE-RESEARCH-AND-MAGNETIC-USE-CASES', 'V1-RELEASE-BACKLOG']:
        for i, task in enumerate(re.findall(r'(?m)^- \[ \] (.+)$', read(D / (filename + '.md'))), 1):
            if filename == 'V1-RELEASE-BACKLOG' and task.startswith(('**Runtime**','**Channel**')):
                task = 'Local operations only. See individual API dispositions below.'
            row('Owner checklist', f'{filename}/{i}', task, 'deferred' in task.lower())
    for name in ['FLOWS', 'V1-FUNCTION-CONTRACT-LEDGER', 'V1-SETTINGS-CONTRACT-LEDGER', 'V1-UI-ACTION-STATE-LEDGER']:
        entries = [ln for ln in read(D / (name + '.md')).splitlines() if ln.startswith('| ')][1:]
        for i, ln in enumerate(entries, 1):
            cols = [c.strip() for c in ln.split('|')[1:]]
            key = cols[0] if name == 'FLOWS' else str(i)
            detail = ' / '.join(cols[:2])
            held = re.search(r'cloud runtime|remote runtime enrollment|cross-device continuation|laptop.off|^installPackage|^previewPackage|^F143\b', detail, re.I)
            row('Trace ' + name, name + '/' + key, f'Check [{name}]({name}.md) / {detail}', bool(held))
    routes = load(S / 'served-route-inventory.json')
    remote = {'createRuntimePairToken','revokeRuntime','revokeWorkspaceRuntimeBinding','reassignChannelHost'}
    owners = {
        '014': 'ConversationMessages|appendConversationMessage',
        '018': 'Usage',
        '002': 'RegistryAgent|AgentBinding',
        '017': 'Backup',
        '003': 'Root',
        '015': 'Task|Step|Delegation',
        '008': 'Environment|ExternalHandoff',
        '006': 'Channel',
        '011': 'Runtime',
    }
    for group, action in [('target_only','Resolve contract and wire or document supported replacement'),
                          ('served_outside_openapi','Review exception and parity'),
                          ('served','Prove behavior, denial, restart and packaged outcome')]:
        for item in routes[group]:
            route = item['method'] + ' ' + item['path']
            op = item.get('operation_id', route)
            owner = next((f for f, pattern in owners.items() if re.search(pattern, op)), None)
            if group == 'target_only' and not owner:
                raise ValueError(op)
            detail = f'{action} / ' + (f'triage {owner} / ' if group == 'target_only' else '') + f'`{route}`'
            if item.get('source'):
                detail += ' / ' + item['source']
            row('Operator ' + group, op, detail, op in remote)
    for filename in ['dec12/operator.openapi.yaml','byoa-v1/operator.json']:
        draft = yaml.safe_load(read(S / 'drafts' / filename))
        for path, verbs in draft['paths'].items():
            for verb, op in verbs.items():
                if verb.lower() in {'get','post','patch','put','delete'}:
                    row('Draft API reviews', 'draft/' + op['operationId'],
                        f'Reconcile {verb.upper()} {path} with canonical API before promotion', filename.startswith('byoa'))
    schema = load(S / 'domain-event.schema.json')
    for branch in schema['allOf']:
        kind = branch['if']['properties']['type']['const']
        ref = branch['then']['properties']['payload']['$ref'].split('/')[-1]
        row('Event verification', kind, f'Check producer transaction, {ref}, replay, stale revisions and UI consumer')
    for f in sorted(D.glob('*-LLD.md')):
        row('Low-level designs', 'Review/' + f.stem, f'Check [{f.stem}]({f.name}) for missing wiring, failure states and tests within local scope.', f.name.startswith('LITESPM-'))
    for line in read(D / 'PERSONAL-WORK.md').splitlines():
        m = re.match(r'^\| (.+?) (\d{3}(?:/\d{3})*) \| (.+?) \| (.+?) \|$', line)
        if m:
            row('Workload proofs', 'Journey/' + m[1], m[2] + ' / ' + m[3] + ' / ' + m[4], 'Deferred.' in m[4])
    for f in ['PERSONAL-WORK-LLD.md','V1-PROJECT-KNOWLEDGE.md','V1-EXECUTION-BLUEPRINT.md']:
        for i, task in enumerate(re.findall(r'(?m)^- \[ \] (.+)$', read(D / f)), 1):
            row('Integration tests', f'{Path(f).stem}/{i}', task, task.startswith('Deferred'))
    for title, owner, test in re.findall(r'(?m)^\| (Q\d+) \| (.*?) \| (.*?) \|', read(D / 'DELIVERY-CONTRACT.md')):
        row('Immediate decisions', title, owner + ' / ' + test)
    assert sections.get('Immediate decisions') and sections.get('Workload proofs')
    order = ['Immediate decisions','Integration tests','Workload proofs','Operator target_only','Draft API reviews']
    lines = ['# Local implementation and verification queue', '',
             'Generated by python scripts/build_delivery_queue.py --write. Run without flags to detect drift.',
             'Edit the owning records. This index reconciles overlapping checks and never grants implementation or release approval.',
             f'{package_count} package tasks across {len(specs)} packages including holds. {len(seen)-len(later)} active review rows and {len(later)} held rows. Counts include evidence checks and overlap.',
             'Follow the [master plan](IMPLEMENTATION-MASTER-PLAN.md), [delivery contract](DELIVERY-CONTRACT.md) and [upgrade checklist](UPGRADE-CROSSWALK-2026-12.md).',
             'Historical status excerpts are hints. Read full task prerequisites before changes. API paths retain inventory spelling. Local segments only for mixed rows.']
    for name in order + [k for k in sections if k not in order]:
        if name in sections:
            lines.extend(['', '## ' + name, '', *sections[name]])
    lines.extend(['', '## Held outside the local queue', '',
                  'See A-62, the V1 boundary and the candidate decisions in the delivery contract. Review hold status before any promotion.', '', *later])
    return '\n'.join(lines) + '\n'


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--write', action='store_true')
    args = parser.parse_args()
    content = generate()
    if args.write:
        OUT.write_bytes(content.encode('utf-8'))
    if read(OUT) != content:
        raise SystemExit('Queue drift. Review owner inputs and regenerate.')
    print(content.splitlines()[4])
