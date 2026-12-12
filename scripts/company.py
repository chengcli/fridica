#!/usr/bin/env python3
"""Create, inspect and generate an offline company of Lark team coordinators."""
import argparse
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys

REPO = Path(__file__).resolve().parents[1]


def roles(unit):
    result = {}
    for squad in unit['squads']:
        prefix = squad['id']
        result[prefix + '_lead'] = squad['name'] + '队长：拆解本小队任务、检查输入和验收条件，向团队负责人提交派工建议和结果。'
        for name, duty in squad['members'].items():
            result[prefix + '_' + name] = duty + '；交付可检查的产物和验证证据。'
    result.update(unit['shared_roles'])
    return result


def validate(company):
    units = company['units']
    by_id = {u['id']: u for u in units}
    if not units or len(by_id) != len(units):
        raise ValueError('团队 ID 必须唯一且不能为空')
    if sum(u['reports_to'] is None for u in units) != 1:
        raise ValueError('公司必须有且只有一个总调度')
    apps = set()
    for unit in units:
        if not re.fullmatch(r'[a-z][a-z0-9_-]{0,23}', unit['id']):
            raise ValueError('团队 ID 格式无效')
        cursor, visited = unit['id'], set()
        while cursor is not None:
            if cursor not in by_id or cursor in visited:
                raise ValueError('上下级关系缺失或形成循环')
            visited.add(cursor)
            cursor = by_id[cursor]['reports_to']
        catalog = roles(unit)
        grouped = [role for group in unit.get('capabilities', {}).values() for role in group]
        if grouped and (len(grouped) != len(set(grouped)) or set(grouped) != set(catalog)):
            raise ValueError('能力分组必须恰好覆盖所有专业角色，且不能重复')
        expected = sum(1 + len(s['members']) for s in unit['squads']) + len(unit['shared_roles'])
        if len(catalog) != expected or not 1 <= len(catalog) <= 64:
            raise ValueError('角色重复或数量超出 1–64')
        if any(name == 'general' or not re.fullmatch(r'[a-z0-9][a-z0-9_-]{0,31}', name) for name in catalog):
            raise ValueError('角色名无效')
        app = unit.get('deployment', {}).get('app_id')
        if app:
            if app in apps:
                raise ValueError('不同团队不能重复使用同一个 Lark App ID')
            apps.add(app)
    return by_id


def contract(unit):
    text = (REPO / 'assets/lark-team-contract.md').read_text()
    count = len(roles(unit))
    text = text.replace('all 20 roles', f'all {count + 1} roles')
    text = text.replace('19 available specialist roles, not 20 concurrent',
                        f'{count} available specialist roles, not {count + 1} concurrent')
    start = text.index('| Role | Responsibility |')
    end = text.index('## Worker reports', start)
    table = '| Role | Responsibility |\n| --- | --- |\n'
    table += ''.join(f'| {name} | {duty.replace(chr(10), " ").replace("|", "/")} |\n'
                     for name, duty in roles(unit).items())
    text = text[:start] + table + '\n' + text[end:]
    text += f'''
## Department mandate

团队：{unit['name']}（{unit['id']}）。任务：{unit['mission']}。
上级：{unit['reports_to'] or '真人管理者'}。负责本团队工作，跨团队请求通过已配置的上级负责人协调。
先查目标、输入和验收要求，再安排执行，最后检查证据并汇报。
小队长是本团队的规划与检查角色。当前只有团队负责人能通过 Fridica 派工；
小队长将子任务清单交回负责人，不得声称已自行创建下属 worker。
组织隶属关系是工作规则，不是运行时强制授权；不得据此扩大工具权限。
涉及对外沟通、发布或部署时，遵守该任务已有授权；没有授权时先准备可检查的结果。
完成条件：实际产物可访问，验证结果明确，未完成事项和责任人已列出。
'''
    if unit.get('project_rules'):
        text += '\n## Project rules\n\n' + '\n'.join('- ' + rule for rule in unit['project_rules']) + '\n'
    if unit.get('source_references'):
        text += '\n## Source references\n\n开始涉及该产品的任务时，先在获授权的工作目录核对这些入口的当前版本；引用路径不授予额外访问权限。\n\n'
        text += '\n'.join('- ' + path for path in unit['source_references']) + '\n'
    return text


def chart(company):
    lines = [f"# {company['name']}组织结构", '',
             '此文件是配置组织图，不代表这些服务已经启动。修改 company.json 后，生成团队时会使用最新岗位定义。', '',
             '```mermaid', 'flowchart TD', '  human["你 / 真人管理者"]']
    for unit in company['units']:
        uid = unit['id']
        lines.append(f'  {uid}["{unit["name"]} · {len(roles(unit)) + 1} 个 AI 角色"]')
        lines.append(f'  {unit["reports_to"] or "human"} --> {uid}')
        for squad in unit['squads']:
            lines.append(f'  {uid} --> {uid}_{squad["id"]}["{squad["name"]}：1 队长 + {len(squad["members"])} 执行角色"]')
        for index, (name, members) in enumerate(unit.get('capabilities', {}).items()):
            lines.append(f'  {uid} --> {uid}_capability_{index}["{name} · {len(members)} 类专业角色"]')
    lines += ['```', '', '能力分组不是额外管理层；按任务选择角色，无需每项任务调用全部角色。',
              '负责人负责派工。自动递归调度、跨团队预算限额及级联停止尚未实现。', '']
    return '\n'.join(lines)


def init(root):
    if root.exists():
        raise ValueError('输出目录已存在，拒绝覆盖')
    company = json.loads((REPO / 'assets/company-structure.json').read_text())
    validate(company)
    for unit in company['units']:
        unit.setdefault('enabled', unit['reports_to'] is None)
        unit['human_owner'] = ''
        unit['deployment'] = dict(app_id='', bot_id='', admin_id='', chat_id='', backend='codex',
                                  agent_home=str(Path.home() / ('.codex-company-' + unit['id'])))
        unit['peer_open_ids'] = {}
    root.mkdir(parents=True, mode=0o700)
    (root / 'contracts').mkdir()
    (root / 'company.json').write_text(json.dumps(company, ensure_ascii=False, indent=2) + '\n')
    (root / '组织结构.md').write_text(chart(company))
    for unit in company['units']:
        (root / 'contracts' / (unit['id'] + '.md')).write_text(contract(unit))
    guide = (REPO / 'docs/company-quickstart.md').read_text()
    guide = guide.replace('COMPANY_PATH', str(root)).replace('REPO_PATH', str(REPO))
    (root / '开始使用.md').write_text(guide)
    (root / '方案说明.md').write_text((REPO / 'docs/product-bot-design.md').read_text())
    total = sum(1 + len(roles(unit)) for unit in company['units'])
    print(f'已创建 {root}：{len(company["units"])} 个负责人配置、{total} 个 AI 角色；未创建 Lark 应用或启动服务。')


def peers_for(unit, by_id):
    result, missing = [], []
    for other in by_id.values():
        adjacent = unit['reports_to'] == other['id'] or other['reports_to'] == unit['id']
        if not adjacent or not other.get('enabled', False):
            continue
        app = other['deployment']['app_id']
        open_id = unit.get('peer_open_ids', {}).get(other['id'], '')
        if not re.fullmatch(r'cli_[A-Za-z0-9_]{1,128}', app) or not re.fullmatch(r'ou_[A-Za-z0-9_]{1,128}', open_id):
            missing.append(other['id'])
        else:
            if open_id in (unit['deployment']['bot_id'], unit['deployment']['admin_id']):
                raise ValueError('协作 Bot ID 不能是自己或管理员')
            result.append(dict(app_id=app, open_id=open_id))
    if len(result) > 32 or len({p['open_id'] for p in result}) != len(result):
        raise ValueError('协作机器人重复或超过 32 个')
    return result, missing


def missing_config(unit):
    d = unit['deployment']
    missing = [k for k in ('app_id', 'bot_id', 'admin_id', 'chat_id') if not d.get(k)]
    if not Path(d.get('agent_home') or '/nonexistent').expanduser().is_dir():
        missing.append('agent_home（先登录）')
    return missing


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command', required=True)
    sub.add_parser('init').add_argument('--output', type=Path, required=True)
    status = sub.add_parser('status')
    status.add_argument('--company', type=Path, required=True)
    generate = sub.add_parser('generate')
    generate.add_argument('--company', type=Path, required=True)
    generate.add_argument('--unit', required=True)
    generate.add_argument('--output', type=Path, help='New output directory; existing deployments are never overwritten')
    generate.add_argument('--standalone', action='store_true', help='Explicitly generate without any peer cooperation')
    args = parser.parse_args()
    try:
        if args.command == 'init':
            init(args.output.expanduser().resolve())
            return
        root = args.company.expanduser().resolve()
        company = json.loads((root / 'company.json').read_text())
        by_id = validate(company)
        if args.command == 'status':
            for unit in by_id.values():
                missing = missing_config(unit)
                _, peer_missing = peers_for(unit, by_id)
                state = '待配置：' + ', '.join(missing) if missing else '基础字段已填（尚未在线验证）'
                print(f"{unit['id']:12} {unit['name']} [{'计划启用' if unit.get('enabled') else '暂缓'}] {state}")
                if peer_missing:
                    print('  待补本应用可见的协作身份：' + ', '.join(peer_missing))
            print('这是离线配置检查，不代表服务在线、权限获批或额度已隔离。')
            return
        unit = by_id[args.unit]
        if not unit.get('enabled'):
            raise ValueError('请先在 company.json 中将该团队 enabled 改为 true')
        missing = missing_config(unit)
        if missing:
            raise ValueError('尚缺：' + ', '.join(missing))
        peers, missing = peers_for(unit, by_id)
        if missing and not args.standalone:
            raise ValueError('协作身份未齐：' + ', '.join(missing) + '；单队试跑可显式加 --standalone')
        if args.standalone:
            peers = []
        out = (args.output or root / 'deployments' / args.unit).expanduser().resolve()
        if out.exists():
            raise ValueError('部署目录已存在；使用 --output 指定新目录，不覆盖正在运行的实例')
        contract_path = root / 'contracts' / (args.unit + '.md')
        contract_path.write_text(contract(unit))
        d = unit['deployment']
        command = [sys.executable, str(REPO / 'scripts/create_lark_team.py'), '--name', args.unit,
                   '--output', str(out), '--workspace', str(root / 'workspaces' / args.unit),
                   '--contract', str(contract_path)]
        for key in ('app_id', 'bot_id', 'admin_id', 'chat_id', 'agent_home', 'backend'):
            command += ['--' + key.replace('_', '-'), d[key]]
        subprocess.run(command, check=True)
        cfg = out / 'config.toml'
        peer_text = '[' + ', '.join('{ app_id = ' + json.dumps(p['app_id']) + ', open_id = ' + json.dumps(p['open_id']) + ' }' for p in peers) + ']'
        cfg.write_text(cfg.read_text().replace('peers = []', 'peers = ' + peer_text, 1))
        print('已生成配置，未启动。启动前运行：')
        launcher = shlex.quote(str(out / 'fridica-team'))
        print(f'{launcher} doctor\n{launcher} start --check-ready --timeout 30\n{launcher} start')
        print('只启动一个使用该 App ID 的实例；多团队的并发上限目前分别计算。')
    except (ValueError, KeyError, OSError, subprocess.CalledProcessError) as error:
        parser.exit(2, f'错误：{error}\n')


if __name__ == '__main__':
    main()
