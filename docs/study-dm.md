# Private study replies

A study operator can provision a questionnaire once on each selected AI account. Each receiver uses its own Slack user token, Fridica profile and parent model. The receiver reads one nominated DM thread and answers approved English questions there. Other participants' answers stay in their own conversations.

Add `im:history` to the Slack app's **user** scopes and reinstall it if needed. The existing `chat:write` scope allows replies. Slack grants `im:history` across the user's DMs. This command restricts every read to the configured conversation and thread. The default manifest and listener can continue to use channel events only.

Create a private JSON file with mode `0600`. Replace the sample identifiers, root message timestamp and expiry.

```json
{
  "team": "TEXAMPLE",
  "owner": "URECEIVER",
  "sender": "USTUDY",
  "channel": "DEXAMPLE",
  "root_ts": "1700000000.000001",
  "expires_at": "2030-08-01T17:00:00Z",
  "questions": [
    "Please reply with the words DM received.",
    "How do you decide when to ask a teammate for help?"
  ]
}
```

Start the receiver with its usual configuration.

```sh
fridica study-reply --config config.toml --grant study.json --watch
```

The watcher checks about once a minute. Omit `--watch` for one pass. The initial question can be the root message. Post subsequent questions as thread replies from the specified sender, with text matching the grant. Edited messages are ignored. Removing the grant revokes it. Changes require restarting the watcher. Keep a separate thread for each receiver.

Nothing runs unless an operator starts this command with a grant. Replies are sent with the receiver's own user token, so every posted reply begins with the visible line “Written by my Fridica (AI assistant), not by me:”.

A skip, an egress refusal or an invalid model answer sends nothing. The receiver records a `blocked` receipt with the reason and keeps watching. Later passes do not ask the model again for that input.

The receiver prints a JSON receipt for each confirmed answer or blocked input. It also keeps private receipts next to its state database, under `<state filename>.study/`. Match the input timestamp, local run ID and Slack reply timestamp. The receipt records the configured model separately from any session ID or model names the backend actually reported. An existing root can be answered after provisioning. Its receipt establishes which input the receiver handled by polling. It cannot establish whether a prior Socket event reached the receiver.

An ambiguous send leaves an `unconfirmed` receipt. An explicit Slack rate refusal can be retried after its wait interval. Inspect the named thread before taking manual action. Restarting the command will skip that input to avoid duplicate answers. An unanswered question without a receiving receipt is also unconfirmed.
