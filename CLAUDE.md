# CLAUDE.md

## Progress notes (every session)

Before a session ends, update `docs/next-session.md` (its `## Status` block: Status, Updated, This session, Next step, Waiting on Vin). Keep Vin's project sheet current too: at the end of every session, before reporting, update this project's row in its source tab of "Vin's Projects" (Focus Projects, Autopilot Projects or IRL & Robotics) with status, next step, open PRs and progress toward Done when. Never edit the Now or Shipped & Upkeep tabs.

## Done when

The engine opens a real SQLite file, answers SELECT with WHERE, JOIN, GROUP BY and ORDER BY, passes a published set of sqllogictest files in CI with the count in the README, and the playground is live.

Once this is met, the project is finished: don't add features or polish, only fix real bugs.

## Safety and quality (every session)

Vin's first priority is that this project never gets him into security or legal trouble. Quality comes next. Take the time and add the free tools you need; ask before anything that costs money.

- **Secrets:** never commit keys, tokens, passwords or personal data. Use environment variables or Worker secrets, keep `.env*` and `.dev.vars` in `.gitignore`, and give `.env.example` names only. If a secret was ever committed, treat it as leaked: flag it for rotation, don't just delete the line.
- **Licences:** before adding any dependency, font, image, icon, sound, model, dataset or API, check its licence allows this use (including commercial use and redistribution in a public repo). Record what you add and its licence in `THIRD_PARTY_NOTICES.md`. Never copy code from somewhere without a compatible licence.
- **API and data terms:** read and follow each service's terms of use: rate limits, caching limits, required attribution, and whether public or commercial use is allowed. No scraping a site whose terms or robots.txt forbid it. Keep API keys server-side, and put rate limits and an origin allow-list on any proxy or Worker so it can't be abused or run up costs.
- **Personal data:** collect none unless the feature needs it, keep it on the user's device where possible, and add a short privacy note (what is collected, where it goes, how to delete it) to any app or extension that handles user data. Keep Singapore's PDPA in mind; browser extensions also need a privacy policy for store listings.
- **Trademarks and copyright:** don't use other companies' logos, names, characters, art or music unless clearly allowed. Fan projects carry a "not affiliated with or endorsed by" disclaimer and use no official assets.
- **Dependencies and CI:** prefer small, well-maintained, widely used packages; keep them patched (`npm audit`, `cargo audit`, Dependabot). Pin GitHub Actions to commit SHAs with least-privilege `permissions:` and never use `pull_request_target`. Extensions request the narrowest permissions that work.
- **Git identity:** commit and push only as `vincentwesley <221810966+vincentwesley@users.noreply.github.com>`, never as Claude or any other name. In a fresh environment, pass it on each commit (`git -c user.name=vincentwesley -c user.email=221810966+vincentwesley@users.noreply.github.com commit ...`) or set it in the repo before the first commit, and check `git log -1 --format="%an <%ae>"` before pushing. CI rejects any other identity.
- **When unsure:** don't guess on anything risky. Add it to `docs/next-session.md` under "Waiting on Vin" with what could go wrong and what you recommend, and carry on with the safe parts.
- **Design:** the shared palette, fonts and starter styles (`vincentwesley/house`) are a reference, not a rule. Adapt or drop fonts, colours and layout when another choice serves this project better; keep accessibility (contrast, reduced motion, keyboard use) either way.
