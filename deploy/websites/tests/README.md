# Local security checks

Run from the repository root. These tests use disposable local state and public
synthetic data. They do not call the live PoCol network or use an existing wallet.

```bash
python3 -B -m unittest discover -s deploy/websites/tests -p 'test_*.py' -v
python3 -B deploy/websites/tools/site_identity.py --check
php deploy/websites/tests/api_security.php
python3 -B deploy/websites/tests/reward_check_mutants.py                    # each reward.php check removed alone must fail it
python3 -B deploy/websites/tests/network_budget.py                          # the summary at 10,000 members vs Gateway.charge
PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs \
  POCOL_CHROMIUM=/path/to/chromium node deploy/websites/tests/site_pages.mjs        # every page: width, RTL, links, CSP
python3 -B -m unittest discover -s deploy/rewards -p test_explorer_api.py -v   # the explorer's /api reads (Sites W8)
python3 -B -m unittest discover -s deploy/explorer -v                         # the explorer gateway host's Caddy site
node --test deploy/websites/tests/explorer_w7.test.mjs                        # the explorer's W7 edits and helpers
node --test deploy/websites/tests/explorer_prod.test.mjs                      # the explorer's production-readiness edits
node --test deploy/websites/tests/explorer_insights.test.mjs                  # the Holders and Miners map edits and module
PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs \
  POCOL_CHROMIUM=/path/to/chromium node deploy/websites/tests/browser_security.mjs
PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs \
  POCOL_CHROMIUM=/path/to/chromium node deploy/websites/tests/explorer_w7_browser.mjs   # the W7 Overview, fake relay
PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs POCOL_INSIGHTS_SHOTS=/tmp/shots \
  POCOL_CHROMIUM=/path/to/chromium node deploy/websites/tests/explorer_insights_browser.mjs   # Holders, Miners map
```

## Explorer v3 membership (Sites W7)

The explorer bundle has no sources (owner answer Q1), so W7 is a list of anchored edits,
`tools/explorer-w7-edits.json`, applied once with `python3 -B deploy/websites/tools/site_identity.py --edits
deploy/websites/tools/explorer-w7-edits.json` (the tool renames the bundle and rewrites index.html, SHA256SUMS.txt and
the S1 include list). `explorer_w7.test.mjs` checks that the served bundle carries exactly those edits (undone in
reverse they leave no `PocolW7` name; redone they give the bundle byte for byte), runs the extracted label, bond and
Registry-decoding helpers in `node:vm` over every bondState, status and tomb value, the ACCRUING thresholds and all 8
Registry selectors (checked against keccak-256 of the PoColSystemV3.sol signatures) with bad calldata, and checks that
the refresh reads one `pocol_getMembers` page and light blocks. `test_explorer_w7_size.py` sends that refresh through
the gateway's relay at the mainnet profile's bounds: each request (and all three together) stays under 4 MiB, one
full block (about 393 KB) fits, and 20 full blocks, the refresh before W7, are refused.
`explorer_w7_browser.mjs` loads the snapshot in Chromium against a fake relay (no node or gateway; every outside
request aborted) with 300 members: when the gateway refuses the refresh's transaction read (429, its busy answer) after
the status and block reads, the Latest transactions panel says so with the gateway's message instead of "No
transactions in this window" (also for a message without a closing period); the Overview never presents the loaded
members page as registered miners (since the Miners map edits below, its map is the insights card); and an account view left open follows the loaded window: when the head
moves on, the account's new transaction appears, one that left the latest 20 blocks goes, and only the new block is
read in full (the activity caches each block's matches by hash); when that read is refused, the last list stays with a
warning above it that it may be out of date.

## Explorer production readiness (2026-11-22)

`tools/explorer-prod-edits.json` holds anchored edits applied after W7 and the site-truth edits (same tool, same
rules), checked by `explorer_prod.test.mjs`: undone in reverse they leave no `PocolP1` name and redone they give the
served bundle byte for byte. The bundle's relay read (`it`, every `/api/rpc.php` request) retries a transient refusal
twice, 1.5 s and then 3 s later, and a 429 no sooner than its `Retry-After` (the gateway sends 3 s; at most 30 s are
honoured): the relay's busy or failure answer (HTTP 429, 502, 503) and a read that the node or gateway answered busy or
temporarily unavailable (-32021, -32000). Any other answer is reported at once, as before. The test runs the read in
`node:vm` with a scripted fetch. The reason was `explorer_smoke.mjs`'s registerReplacing check, which failed in CI (run
44985665129, the dialog never showed the decoded call). The likely cause, inferred and reproduced with a fake relay but
not confirmed from that run (its artifact could not be downloaded): the transaction view's receipt read is heavy on v3,
a node whose heavy lane is full answers it -32021 busy, and the view reported that as final ("Unable to load this
result: busy"), so the smoke waited its 60 s and failed. `explorer_w7_browser.mjs` scenario 5 reproduces this with a
fake relay: the receipt read answered busy once now shows the decoded call and the named member, and busy three times
in a row is reported after two retries. On a failure the smoke now prints what the dialog showed. The same edits add
two texts. The Transactions tab names the first block the gateway's transaction index still keeps
(`pocol_transactions.py` `index.from`) once older blocks have been removed. The Miner map says that the network records
no miner location and that peers are not placed by their IP addresses; it no longer points to a GeoIP installer that
does not exist. Since the Holders and Miners map edits (below) that notice and the old one-node map stay in the bundle
byte for byte, so these edits still replay, but they are never reached: `explorer_prod.test.mjs` checks that.

## Explorer Holders page and Miners map (development/explorer/MINERS-MAP-HOLDERS.md)

`tools/explorer-insights-edits.json` (5 anchored edits, applied last, same tool and rules) adds the `Holders` tab, the
Holders and Miner map subtitles, and three empty mount points (`div#pocol-holders`, `div#pocol-miners-map`, and the
Overview's `div#pocol-miners-map-compact`) in place of the old one-node map component, whose v1 poll of
`/api/miner-locations.php` no longer runs; it exposes `globalThis.PocolExplorerShared = {chainId, genesisHash,
countries}` from the bundle's own identity constants (`Ae`, `je`, so no identity literal is added) and its 240 Natural
Earth shapes. The views are a hand-written module, `assets/pocol-insights.js` and `.css` (index.html loads them with
`?v=` content versions that `site_identity.py` keeps; both are in the S1 include list). It validates every answer of
`/api/holders.php`, `/api/holders-stats.php` and `/api/miner-geography.php` (schema, the bundle's chain identity, shapes,
integer strings, the supply identities, exact shares; for the map, `pocol-miners-geography-v3`'s exact keys, its time
aligned to its epoch, counts that add up and the country order, so a v2 answer shows nothing) before showing any of it, formats amounts from BigInt and
percentages from integer ratios, and is English or Arabic (RTL, Western digits, `localStorage`
`pocol-explorer-language`) for these views only. `explorer_insights.test.mjs` replays the edits and tests the module's
pure functions (validators with each broken field, clustering, zoom bounds, markers with no eligibility split,
choropleth ranges, text parity).
`explorer_insights_browser.mjs` serves the snapshot with the gateway's CSP and contract-shaped fixtures: paging pinned to
the snapshot, the order, type, search and size controls, copy, the account dialog, "Newer data available", the 409
reset, a 429 retry, a refused answer, the completeness notice, the history empty state, Arabic and its persistence, the
map's shapes, choropleth, clustering and its split on zoom, the country panel, layers, the country table with Unknown,
the sources and limits, the epoch facts (updated every 30 minutes, next update), no block, reward, connected or
report-time text in the map view (English and Arabic), a v2 answer refused, the Overview card, and no horizontal scroll at 360, 768, 1024 and 1440 px.
`explorer_w7_browser.mjs` scenarios 3 and 7 and the smoke now check the new map in place of the old notice.
The two chart colours, `#1aa9e4` and the explorer's inactive grey `#8298aa`, fail the dataviz palette check
(normal-vision ΔE 10.6 < 15; the grey is below the chroma floor; CVD ΔE 8.7 passes), so they never carry meaning
alone: segments carry their share as a label or in the legend, the map's rings are named in each marker's label and
tooltip, and every chart has a table view.

## Site texts and download checks (Sites W14)

The retired activation texts and the in-place extension update are anchored edits, `tools/w14-text-edits.json`
(pocol.net, the IDE's DEPLOY-README-AR.txt and download label, the Studio's install dialog), plus a direct edit of
`prototypes/pocol-studio/QUICKSTART-AR.txt`. `test_w14_texts.py` refuses "PoCol Mainnet activation", the
`[2,"15000"]` schedule and every same-folder, replace-the-files or Reload update text (English and Arabic) in each
served file, the Studio files and the quick start; it checks that its patterns find the old texts, that the guide, the
pocol.net help, the Studio dialog, the quick start and DEPLOY-README-AR.txt give README-IDE.md's order (export the
wallet, Remove, verify the signature, Load unpacked, compare the extension ID with pocol.net, import the wallet) in both
languages without a version number, and that DEPLOY-README-AR.txt sections 2 and 4 are for a fresh network with the
anchored network block kept. The Studio's `tests/model.test.mjs` pins the two install3 texts.
`test_site_identity.py` covers the extension version labels (package.json's version; "X or later" capability messages
exempt), the native package names (assemble_release.py's at package.py's version; the linked retired names exempt only
while linked), `--download` (kept-out lines written, superseded ones dropped, a tracked superseded file refused), the
`keptOut` list (only its lines are carried, so a deleted tracked `.sha256` fails `--check`) and
that the W14 edits, undone on a copy, give back every served file byte for byte.

## Download links and privacy policy (2026-11-22)

`test_downloads.py` checks that every pocol.net `downloads/` link names a file of the snapshot or a `keptOut` file, that
no page links or names a retired network's package (`PoCol-Mainnet-0.4.x` or older; the owner's request of 2026-11-23
removed the last, labelled link and the `LEGACY_NATIVE` exemption), and that the "MAINNET EDITION" buttons offer no package before the signed release. `test_privacy_page.py`
checks `privacy.html` against `privacy.js` (English static text, Arabic for every entry, text-only rendering, the footer
link on every page) and each statement of the policy against the code it describes; since 2026-11-25 that includes the
Miners map item (`test_the_miner_map_geoip_statement_is_what_the_code_does`: only public addresses are looked up, in a
local file, each replaced by its keyed id, the report's source after its signature, no write but the database build,
no network import in `pocol_geoip.py`, an exact-key public answer, the DB-IP attribution in both languages; since
2026-11-29, the live-map contract `pocol-miners-geography-v3`: per country only located miners and nodes, a country
shown even with one miner, 30-minute epochs and the two-epoch confirmation, in both languages). `explorer_insights_browser.mjs` checks the map's
attribution in English and Arabic and on the Overview card: DB-IP's wording linked to db-ip.com, CC BY 4.0 linked to the
licence, the conversion notice, and only Natural Earth without a database. `browser_security.mjs` renders the
policy in both languages at 390 px. `api_security.php` counts HELD (1) and ACCRUING (4) members as eligible miners. Its reward vectors each balance (paid,
bond and beneficiary count agree), so only the check a vector names refuses it; `reward_check_mutants.py` removes each
`reward.php` refusal check alone (duplicate pair, empty beneficiary, explicit zero bond fill, a final block's
`settlementHeight` key and null value, the `closing` key, a boolean `winnerAccruing`, a final block's empty pot, source,
specVersion, the paid and bond sums) and requires the suite to fail each time. `projectedBondWei <= projectedPaidWei` is
implied by the per-beneficiary sums and cannot fail alone, so it is not in the list (2026-11-22 review).
`network_budget.py` runs `api/network.php`'s summary at 10,000 members, records its two requests (`pocol_status`,
`pocol_getParams`, `pocol_getMemberCounts`, then 20 blocks: 42 gateway tokens whatever the membership) and replays
them, every 10 s for five minutes, through the real `Gateway.charge` beside explorer visitors reading at half the
refill rate: no request of either may be refused. The paged summary it replaces cost 222 tokens a refresh there and
failed it. `api_security.php` checks the counts (one block, live + tomb and the bond states add up, eligible within
live, HELD and ACCRUING) and the 15 s deadline of a refresh across its requests.

## pocol.net deployment content (2026-11-23)

`test_served_content.py` reads pocol.net's tracked files for the owner's request of 2026-11-23 (the cPanel deployment of
PoCol Mainnet): no served file names a test network ("Testnet", "test net", in English or Arabic, hidden i18n keys
included; the keys `networkTestnet`, `appsTestnet` and `appsTestnetNote` were renamed `networkName`, `appsEdition` and
`appsEditionNote` with unchanged values) or a release below 0.5.0, the retired network is named only in sentences of
its true notices (the migration warnings and the 404 note), and `sitemap.xml` lists exactly the served pages but
`404.html` and `faucet.html` (the faucet page stays out of it so that `FaucetPage`'s list of the files that name the
faucet is unchanged; the home page links it). Each pinned GitHub source link (the pages' and the guide's) is read at
its commit from the local history: the file and its line anchor exist, it names no retired identity outside
`development/`, and an extension or Studio source is this tree's release (the review of the links, 2026-11-23); a
shallow clone without the commit skips it, and the websites workflow checks out the full history.

## pocol.net cPanel package (2026-11-23)

`test_package_site.py` builds `tools/package_site.py`'s package from scratch Git repositories and from the repository's
own snapshot: the ZIP holds exactly the committed snapshot but `.htaccess` (shipped beside it), each file as
`SHA256SUMS.txt` lists it; two builds are byte-identical; entries are sorted, 0644 and 0755, dated the commit time, with
no extra field; a later commit gets a later time and name; ignored and untracked files never ship; a dirty tree, a stale
or incomplete `SHA256SUMS.txt`, a non-empty output folder and every file a document root must never hold are refused;
and both guides are filled, run the same commands, keep the stale-file sentence of the earlier `README-AR.txt`, and
name for deletion only files that `host_files.py` marks DELETE; no backup archive path lies in the Document Root
(File Manager's Compress dialog names `/pocol-backups/`), and steps 2 and 10 run as written in a scratch home folder
restore the earlier site byte for byte, without the package's files and folders (2026-11-23 review). On a clean checkout it also runs the build with
`site_identity.py --check`.

## Site truth (owner decision 4, 2026-11-18)

`test_launch_decisions.py` (`LaunchTexts`) refuses the removed launch-blocking and retired-network texts in every
served file, in English and Arabic. These include "production readiness", "simnet-only", "production qualification",
"production admission", the old "Upgrade existing network" and migration steps, a pending Chrome Web Store release and
the old explorer installer, the pending Android update and the key backup that the retired wallet lacks. A check also confirms that each pattern finds its old text, and that the home page's static wallet-download texts are about-locales.js's English. The test checks that the
status page reports the open gates as node-local and that each guide page's static source list is the guide's, with
every `<code>` label matching the commit its link pins. `test_site_identity.py` checks that `tools/site-truth-edits.json`,
undone on a copy, gives back the served explorer bundle and its derived files byte for byte.

The Python tests (`test_site_identity.py`) switch a temporary copy of the snapshots to a test identity and back
(byte-identical), check that a moved, duplicated or stray anchor fails and writes nothing, exercise anchored edits and
every `--check` refusal, and guard `config.php`: none is tracked, `.gitignore` ignores it, the tool never reads one.
They also check that the explorer snapshot is static (Sites W8): no `api/`, `.php` or dotfile, which `--check` refuses.

The PHP test needs PHP 8.1 or later (the endpoints use a readonly property and a `never` return type), curl and POSIX
functions on Linux. Its 98 checks exercise pocol.net's network summary and
reward page (`pocol.net/api/network.php`, `reward.php`): pinned summary identity/branch consistency, the paged
`pocol_getMembers` reads (600 and 10,000 members, a page at another block, a short page, a changed count, over 10,000),
the v3 reward summary (pot = issued + fees - fee share + carry in; paid + burned + carried; bond fills; final and
closing blocks; v1, spec-1, a foreign source and stale answers refused; the six snapshots of
`deploy/rewards/testdata/v3-devnet-tape.json`) and private cache/lock handling with injectable transports. It does not start a PHP web server or validate
the production host configuration. The explorer relay's 43 checks (the request/response validators of the retired
`explorer.pocol.net/api/lib.php`, including the v3 membership and finality reads and their bounds) are in
`deploy/rewards/test_explorer_api.py`, against the gateway handlers that replace it, with tests of every handler over
loopback and 131 requests recorded from the PHP relays themselves (`deploy/rewards/testdata/explorer-php-vectors.json`).

The browser test needs Playwright (tested with 1.62.1) and an installed Chromium
(tested with 155.0.8059.79). It serves the four website roots on loopback only,
aborts HTTP requests outside each test origin, closes WebSockets, and checks that
no service worker was registered. It compiles with the existing IDE's bundled
Solidity 0.8.38, refuses a remote Solidity import, then deploys and calls a simple
contract in the existing browser worker's local Ethereum simulation. No compiler
or generated website bundle is modified. `POCOL_CHROMIUM` defaults to the system
Chromium path `/usr/bin/chromium`.

The fee faucet's claim page (`pocol.net/faucet.html`) is loaded in English and Arabic with explorer.pocol.net blocked
(its status and a claim must show the unreachable message), then in a second context where a Playwright route stubs
`https://explorer.pocol.net/faucet/status` and `/faucet/claim` (CORS answers for the local origin): the amount and the
transfers left, a malformed address refused before any request, a claim body of exactly `{"address"}` as JSON, the
transaction hash, address and explorer link after a transfer, a success answer over the 16 KiB cap read as a
transfer that may exist, the figures aligned with their labels in Arabic, the Arabic "check the explorer first" text for
`unknown_outcome` (with a server message that is never rendered as HTML), and a disabled button when no transfer is
left today. The real faucet and gateway route are not contacted.

The reward panel is loaded with stubbed `/api/reward.php` summaries (English and Arabic at 390 px; the bond-fill,
closing and final-block texts; v1, an unbalanced split, a wrong pot and another chain shown as unavailable), and the
download section empty and filled the way `tools/release_page.py` fills it (no horizontal scroll at 390 px in Arabic;
non-https links refused).

These 57 browser checks use no browser extension. They do not establish extension
viewer isolation, signing authorization, production HTTP headers (the explorer smoke checks the explorer's), compatibility on
other browsers or equivalence between this local EVM and PoCol consensus.

## Pages, links and headers (2026-11-22)

```bash
PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs POCOL_CHROMIUM=/path/to/chromium node deploy/websites/tests/site_pages.mjs
```

`site_pages.mjs` serves pocol.net, Studio and the IDE with their own `.htaccess` headers and loads every page at
390x844 and 1366x900, in English and Arabic (the IDE in English): no horizontal scroll, `dir="rtl"` in Arabic, no page
error, no CSP violation, and every rendered link resolves (a snapshot or kept-out file, a rendered `#fragment`, an
explorer snapshot file, a pinned GitHub path at its commit in the local history; other links are listed, not fetched).
A missing path answers the bilingual 404 page. Links inside Studio's dialogs are not rendered at load and so not
checked there (`prototypes/pocol-studio/tests/model.test.mjs` checks the install dialog's).

`test_guide_pages.py` checks that each guide page's static English is `guide-content.js`'s render (sections, intro,
description and table of contents) and that each in-page link has its target. `test_host_files.py` checks
`tools/host_files.py` with synthetic host listings (cPanel's `.user.ini`, `php.ini` and `error_log` kept; a differing
`.htaccess` merged, not replaced). `test_release_page.py` signs a synthetic release with a throwaway
ed25519 key in a temporary copy and checks `tools/release_page.py` (needs `ssh-keygen`).

## Explorer smoke on a v3 devnet (Sites W11, W8)

```bash
node deploy/websites/tests/explorer_smoke.mjs   # needs python3, Playwright/Chromium, the pocold release binaries and caddy
```

It starts a local v3 devnet, switches a temporary copy of the snapshots (under `$RUNNER_TEMP`, else the system temp
directory) to the devnet's identity with `tools/site_identity.py --to`, and serves the explorer the way the gateway
host does (owner decision 9): its static files (checked against its `SHA256SUMS.txt`) behind a loopback copy of the
gateway host's Caddy site (`deploy/explorer/explorer_site.py test-config`: the production block with an
`http://127.0.0.1` address, the test gateway port and the copy's root), in front of a local
`deploy/rewards/gateway.py --v3-network --site-origin`. It checks that `/api/rpc.php` relays to the devnet, that
`/api/health.php` answers HTTP 200 with `networkMatch: true` and `PASS`, that the page and the `/api` answers carry the
explorer's CSP, X-Frame-Options, Referrer-Policy, Permissions-Policy, nosniff and no-store, that `/api/rpc.php`
refuses a foreign Origin, a GET, a 16385-byte body, a batch of 21 and a method outside its allow-list, that server,
hidden and missing paths are 404, that the bundle shows the devnet's live head under its CSP without a violation, that
no answer reaches 4 MiB and that no request leaves the page's origin. `POCOL_EXPLORER_FRONT=caddy` (CI) requires
Caddy; without Caddy (`=node`, the default then) a small Node front serves the same block's routes, headers and
hidden-path rule, read from its text, so Caddy's own handling is tested only with Caddy. The explorer's v3 membership
(Sites W7) is checked live: a throwaway devnet account registers with a quarter of B_reg and another sends
`registerReplacing` naming a miner; the refresh reads one `pocol_getMembers` page and `full=false` block lists only
(never `pocol_getMiners`; full blocks one per request), the account view shows "Earning bond" with the bond as
x/B PCOL, the transaction view decodes the call and shows that miner's record read at the head, and the Miners tab and the
Overview count the loaded page. A three-miner devnet cannot fill the member set, so that replacement reverts: its
decoding and the victim read are what is checked. The gateway also runs the holders index (`POCOL_HOLDERS_DB`) and
the miner map with a GeoIP database built from the synthetic `deploy/rewards/testdata/geoip-sample.csv` (release
2000-01, not DB-IP data) and no reporters' credential: `/api/holders.php` ranks the holders by Total with the newcomer
as a miner ID holding its bond; `/api/holders-stats.php` answers the same snapshot with the holder count, a sum of
Total equal to the balances less the protocol burns, and the devnet's genesis difference (its `--accounts` and the
founders' bonds are not the Mainnet profile's 10^24 wei per founder) published exactly as `unlocatedWei` with
`complete: false`; `/api/miner-geography.php` (`pocol-miners-geography-v3`, one answer per aligned 30-minute epoch, so
its registry snapshot may predate the newcomer's registration) counts every registered miner of its snapshot as Unknown
with the observer as its only source (kind, name and freshness) and no per-country block, reward or activity figure; `POST /api/geo-report.php` is 503 and a holders size of 7 is 400. In the page, the Holders tab lists every
holder of the index (ranks, the newcomer as a Miner) with its statistics, the Miner map tab draws the map with the
registry's count, the Unknown row and the DB-IP attribution and none of the old one-node notice, and the Overview's map
card gives the same counts; the Holders tab joins the 390 and 1366 px scroll checks. Operator reports (with the
live map's two-epoch confirmation, on shortened epochs in that test's gateway only), the holders supply identity on a
devnet's true genesis supply, rewards and reorganizations are checked in `deploy/explorer/e2e_explorer_devnet.py`. A failed run keeps its work directory's logs and inputs (`explorer-gateway.log`,
`caddy.log`, the `Caddyfile`, the devnet's node logs) in `$POCOL_E2E_KEEP` (CI: `evidence/kept`, uploaded) or
`prototypes/pocol-extension/tests/failures/`.

The IDE smoke (a contract compiled with the IDE's own compiler and deployed through the extension and a local Studio
gateway, then loaded and read in the IDE's own UI through its switched `rpcUrl`) is in
`prototypes/pocol-extension/tests/e2e_publisher_gateway.mjs`. Both run in `.github/workflows/sites-e2e.yml`.
