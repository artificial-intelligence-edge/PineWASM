# Try the local Wasm package

Use Node.js 24 with npm and a clean checkout that meets the
[build prerequisites](../docs/releasing.md#trusted-build-environment).
Run these commands from the repository root in one shell. Both examples
resolve `@aiedge/pinewasm` from the tarball installed in a temporary project.

```sh
cargo xtask setup
export GITHUB_SHA="$(git rev-parse HEAD)"
export RUNNER_TEMP="$(mktemp -d)"
npm pack --dry-run --json ./target/wasm-pkg > "$RUNNER_TEMP/pinewasm-npm-pack.json"
tarball="$(npm pack ./target/wasm-pkg --pack-destination "$RUNNER_TEMP")"
consumer="$RUNNER_TEMP/pinewasm-consumer"
mkdir "$consumer"
cp examples/js/npm-surface.mjs examples/ts/strict-consumer.mts "$consumer/"
cd "$consumer"
npm init --yes
npm install --ignore-scripts --no-audit --no-fund --save-dev typescript@5.9.3
npm install --offline --ignore-scripts --no-audit --no-fund "$RUNNER_TEMP/$tarball"
```

[The JavaScript example](js/npm-surface.mjs) checks the npm file list and
the build revision using `RUNNER_TEMP` and `GITHUB_SHA`. It initializes
the compiler, runs Pine scripts and exercises the AOT API.

```sh
node npm-surface.mjs
```

[The TypeScript example](ts/strict-consumer.mts) checks the public types.
Its `@ts-expect-error` lines verify that invalid calls and private imports
still fail. Run the type checker in the same temporary project.

```sh
npx --no-install tsc --strict --exactOptionalPropertyTypes --noEmit \
  --target ES2022 --module NodeNext --moduleResolution NodeNext \
  --lib ES2022,DOM,ESNext.Disposable strict-consumer.mts
```

Both checks exit silently on success.
