[KEEP] — Same task & files are warm; stay here to save re-read tokens.

Here is your ready-to-use `rule.toml` (save it locally **outside** the public `rg_chain` repo so no real number is committed):

```toml
name = "callid-objid-global"
description = "Seed MSISDN, then globally correlate CallID (hex only) and Obj ID"

[window]
timestamp_regex = '^(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})'
timestamp_format = "YYYY-MM-DD HH:MM:SS"

[seed]
literal = true

# Extracts ONLY the 16-hex value (e.g. 000e6aeba96016b5) and searches globally
[[extract]]
name = "call_id"
regex = 'CallID=([0-9a-fA-F]{16})'
scope = "global"
max_rounds = 3
literal = true

# Extracts the full "Obj ID = 7829" phrase so global literal search doesn't
# accidentally match "7829" inside phone numbers, timestamps, or other IDs
[[extract]]
name = "obj_id"
regex = '(Obj ID\s*=\s*\d+)'
scope = "global"
max_rounds = 3
literal = true
```

### Run It
```bash
rg-chain --rule rule.toml --seed 962785003395 trace*.log.gz -o result.log
```

*(With an optional time slice:)*
```bash
rg-chain --rule rule.toml --seed 962785003395 \
  --from "2026-12-20 12:04:00" --to "2026-12-20 12:06:00" \
  trace*.log.gz -o result.log
```

### Quick Notes
- **`call_id`:** Captures `000e6aeba96016b5` alone, so it matches across formats (`CallID=...`, `callId=...`, bare ID, etc.).
- **`obj_id`:** Because `scope = "global"` currently matches extracted tokens as literal strings in `Aho-Corasick` (and only `window` scope uses `match_template`), capturing the full `(Obj ID\s*=\s*\d+)` avoids noisy false matches on bare numbers like `7829`. If you ever see inconsistent spacing (e.g. `Obj ID=7829` vs `Obj ID = 7829`), you can switch that line to `regex = 'Obj ID\s*=\s*(\d+)'` — just expect some extra hits on `7829`.