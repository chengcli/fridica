# Slack → Lark migration coverage

The application bot and human administrator are separate Lark identities. This
matrix describes source support, not proof that every external integration has
been configured in a live tenant.

| Capability | Lark implementation / boundary |
| --- | --- |
| Mentions, private messages, ordinary group context | Native event normalization; configured chat allowlist |
| Administrator `!f` | Explicit human `admin_open_id`; other senders and history replay denied |
| Thread continuation and worker sessions | Native message roots; shared worker/runtime state |
| Claude/Codex, local/SSH workers, placement and limits | Shared runtime; unchanged workspace and credential requirements |
| Team specialist roles | Optional owner.worker_roles shared by Slack/Lark schemas and delegation validation; 20-role Lark contract and offline instance generator; not 20 platform bots |
| Approvals, pause/resume, interruption and retries | Shared owner controls, CLI and dashboard |
| Durable inbox/outbox and restart recovery | Shared SQLite store; native event dedup and delivery receipts |
| Parent and limit configuration updates | Shared live editor; transport identity changes require restart |
| History and missed mentions | Bounded chat/thread pagination, durable overlap watermark, five-minute polling |
| Text/rich text, incoming files/images, outgoing artifacts | Native decoding, scoped resource downloads, file upload/reply |
| Names and setup discovery | Group/member lookup; `configure --detect`; no implicit admin discovery |
| Linked message context | Explicit `lark:oc_CHAT:om_MESSAGE`; fixed API origin and chat scope |
| GitHub/Jira/Overleaf integrations | Shared implementations; native root ownership mapped to human admin; separately configure credentials |
| Independent study-question replies | Private Lark thread, explicit expiring grant, exact human sender/questions, durable receipts; bot voice |
| Dashboard links | Open Lark chat; exact encrypted message links not generated |
| Peer metadata / bot-to-bot coordination | Explicit app/open-ID peer allowlist, real bot mentions, bounded metadata footer, shared peer turn/rate limits; requires include-bot permission and real peer setup |
| Slack human-user posting identity | Replaced by Lark application bot |
| Cross-thread ledger associations | Native references resolve message/root IDs to stored threads within the same workspace/chat; summaries and handoffs use the shared ledger |

Message edits/deletes, reactions and interactive cards are not additional features
of this migration. Lark history and uploads are bounded; a failed/truncated read is
not treated as a complete archive. Real tenant validation must supplement mocked
network tests. In particular, incoming attachment resources and outgoing file
visibility need an actual file conversation to validate end to end.

The SQLite 0.4.0 dependency is vendored with a narrowly scoped native-reference
patch (see `vendor/fridica-store-sqlite/PATCHES.md`). Its public interface and
database schema remain unchanged. Peer interoperability is tested with HTTP/event
fixtures; an actual second bot and approved include-bot scope are required before
claiming a live two-bot integration.
