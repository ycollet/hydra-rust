# Community script gallery

This directory contains third-party sketches from the public [Hydra sketch database](https://api.hydrasynth.xyz/sketches).
Matching JSON files retain the available sketch metadata.
For example, `lsDpxhS5PC03r02p.json` describes `lsDpxhS5PC03r02p.hydra`.

This directory also includes the web editor's [built-in examples](https://github.com/hydra-synth/hydra-server/blob/d07b7c24787c1288a970d06f0fb8f8d73aa604c0/frontend/web-editor/src/stores/examples.json).
Their original identifiers preserve references from community sketches.
For example, `eerie_ear_0.json` describes `eerie_ear_0.hydra`.
Each imported JSON file records its upstream source.
The upstream repository declares [AGPL-3.0](HYDRA_SERVER_LICENSE.txt).
Individual script notices still apply.

The project's license does not relicense these third-party scripts.
Preserve each script's author and license notices.
Some scripts declare [Creative Commons Attribution-NonCommercial-ShareAlike 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/).
Check individual notices and permissions before reuse.
Do not assume scripts without notices share the project's license.

Refresh scripts and metadata from the repository root:

```bash
python3 scripts/fetch_corpus.py
```

See the [gallery guide](../../DOCUMENTATION.md#script-gallery) for browsing and loading scripts.
