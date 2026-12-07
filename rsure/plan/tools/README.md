# Plan tools

These two scripts produced the "Sure source map" section at the end of each workstream file. That section lists the files each workstream ports and estimates sizes. Run them again if the scope changes or you move the reference code to a newer Sure.

- `assign.py`: puts every Sure file into a workstream or an out-of-scope bucket (AI, integrations, deferred), using path rules.
- `gen_sources.py`: applies extra per-file overrides, rewrites the `<!-- SOURCE-MAP -->` blocks in `../workstreams/`, and prints the size table used in `../README.md`.

## Regenerate

Run from this folder. Use the commit of the Ruby reference app at the repository root (`git rev-parse HEAD` of the fork point), or any newer Sure commit.

```sh
curl -s "https://api.github.com/repos/we-promise/sure/git/trees/6cc5d9468c26c1c931a315a219581f1c8bce56f7?recursive=1" -o tree.json
python assign.py tree.json json assign.json
python gen_sources.py tree.json assign.json ..
python assign.py tree.json unassigned   # files no rule matched: check them by hand
```

`gen_sources.py` also writes `summary.json` next to `assign.json`. Don't commit `tree.json`, `assign.json` or `summary.json`. Sizes are bytes ÷ 42, Sure's average bytes per line.
