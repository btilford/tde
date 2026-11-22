# Config

tde reads `config.yaml` plus drop-ins from `config.d/` beside it. It never writes
either. `tde config path` prints the path, `tde config check` loads and validates,
`tde config show [--origin]` prints the effective config, and `tde config schema`
prints the JSON Schema.

## Drop-ins and merge rules

Files apply in order: `config.yaml` (optional), then `config.d/*.yaml` by file
name. Dotfiles and non-`.yaml` files are ignored. `config.yaml` may be absent.

- Maps merge key by key.
- Scalars and plain lists replace the earlier value.
- Named-entry lists merge by each entry's `name`: a later file replaces the whole
  entry of that name, and a new name is appended. A list is a named-entry list when
  its path is in `NAMED_LISTS` (`crates/tde-core/src/layers.rs`); that is declared
  per field, never guessed from the data.

Each file is strict on its own, so an error names that file, line and column.

## Editor support (JSON Schema)

`schema/config.schema.json` is generated from the config types and committed. A test
(`committed_schema_is_current`, run by `rust-test` in CI) fails when it drifts;
regenerate with:

```sh
tde config schema > schema/config.schema.json
```

Point an editor at it with a modeline at the top of `config.yaml`:

```yaml
# yaml-language-server: $schema=/path/to/tde/schema/config.schema.json
```

JetBrains, VS Code (YAML extension) and Neovim (`yamlls`) all honor it.

### SchemaStore

`schema/schemastore-entry.json` is the catalog entry for SchemaStore, matching
`**/tde/config.yaml` and `**/tde/config.d/*.yaml`. Its `url` is a placeholder until
the schema has a public home. Submitting it is a separate, manual step.
