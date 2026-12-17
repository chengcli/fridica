# 启动 OfferTrack × SalesMachine 产品交付团队

先读同目录的 `方案说明.md` 和 `组织结构.md`。可编辑配置是 `company.json`。
本目录是待部署配置包，不代表五个 Bot 已上线。原有直属 Lark Bot 仍按原配置运行。

## 五个入口

| ID | 职责 | 角色数（含负责人） |
|---|---|---:|
| hq | 接任务、排优先级、协调两个产品和验收 | 4 |
| offertrack | OfferTrack 的产品实现与本地验证 | 20 |
| salesmachine | SalesMachine 的产品实现与本地验证 | 20 |
| quality | 独立验收和证据结论 | 6 |
| platform | 环境、集成就绪、发布准备和恢复 | 5 |

55 是岗位种类，不是并发进程数或独立账号数。每个团队初始最多执行 2 个任务；
五个实例全部运行可能同时执行 10 个任务，当前没有跨实例全局限制。
可以先接通一个产品队做验收任务，再加入另一个产品；没有必要先启动全部岗位。

## 1. 检查与填写

```sh
cd "REPO_PATH"
python3 scripts/company.py status --company "COMPANY_PATH"
```

在 company.json 中填写各团队的 deployment：app_id、bot_id、admin_id、chat_id、
backend 和 agent_home。human_owner 只是管理备注；admin_id 才是运行时认可的真人管理员。
Open ID 按接收应用核对。所有协作 Bot 使用一个允许的调度群；产品数据仍按产品隔离。
不要把 App Secret、API Key 或真实用户资料写入此文件。

每个对外负责人需要一个 Lark 应用 Bot；后台专业角色不需要独立应用。
新应用的权限和事件步骤见项目 `docs/lark.md`。原有 Bot 可以未来迁移为 hq，
但必须先备份并停止旧实例，再迁移状态和配置，不能直接运行两个相同 App ID 的实例。
本生成器不会迁移现有服务或自动覆盖已有目录。

## 2. 登录、保存凭证

以 OfferTrack 为例：

```sh
CODEX_HOME="$HOME/.codex-company-offertrack" codex login
fridica secret set lark/offertrack/app-secret
```

每个实例都显式绑定 AI 登录。同一账号放进不同目录仍共用额度，pool 名不是计费账户。
API 计费需要另行明确配置；生成的启动器面向 CLI 登录，会清除环境里的 OpenAI/Anthropic API 凭证。

## 3. 生成与检查单队配置

```sh
python3 scripts/company.py generate --company "COMPANY_PATH" --unit offertrack --standalone
"COMPANY_PATH/deployments/offertrack/fridica-team" doctor
"COMPANY_PATH/deployments/offertrack/fridica-team" start --check-ready --timeout 30
```

生成器使用隔离的新工作目录，不会直接授权整个产品仓库。
生成的配置设置 `report_fast_path = false`：每个任务结果都回到负责人安排独立复核，不会直接发出。
开始产品工作前，配置获授权的 checkout 或工作树、依赖与数据夹具；仓库索引只是参考。
OfferTrack 的不同任务可能涉及多个仓库；先明确允许修改哪些仓库和分支。
SalesMachine 生产入口为 apps/production-web，冻结参考不得写入。

全部检查通过后，用启动器的 `start` 在前台运行；保持终端开启。
若 Lark 保存长连接事件前要求连接，先用 `start --observe-only`，完成订阅发布后退出并正常启动。
启动器不会自动安装系统服务，也不会证明真实用户流程成功。

## 4. 接通负责人协作

总调度的 peer_open_ids 填入四个团队 Bot 在总调度应用中可见的 open ID。
各团队填写 hq 在本应用中可见的 open ID；双方启用并发布 include-bot 权限。
当前生成器只连接直属上下级：产品队通过总调度把结果交给独立验收，不直接群发给所有 Bot。

去掉 --standalone 生成联机配置。原目录存在时用 --output 指定新目录，检查后停止旧实例再启动新实例。
新目录使用新状态数据库，不是保留会话的升级流程。需要保留会话时应单独迁移。

## 5. 第一批验收任务

OfferTrack：在隔离测试数据下，检查 Career Home → Work Context → Evidence Gate → Career State，
确认公司原文不直接进入个人档案；交付可复现步骤、版本和证据。

SalesMachine：先复现保存计划、恢复、修改草稿及未知结果不重发；本地 fixture 通过后，
再列出真账号登录、发现和草稿验收步骤。真实点赞、评论需对应动作批准，不能混在基础验证里。

“可以登录”“有代码”“本地 fixture 通过”“已部署”“真账号完成”分开记录。
具体第一优先级由你决定；这些是验收候选，不是本次已经执行的项目任务。

## 边界

当前已有单实例 worker 派工、角色校验、持久线程和任务记录、peer 消息协作。
递归创建小队、硬性跨团队依赖、全局预算/并发、级联停止和公司级统一任务板尚未实现。
不能通过增加提示词把这些能力标成已完成。先跑通两个产品的真实交付闭环，再扩充工兵实例。
