import { defineSpecConfig } from "vasco/dsl";

export default defineSpecConfig({
  version: 1,
  visibility: "public",
  areas: {
    architecture: {
      paths: [
        "Cargo.toml",
        "crates/zion/Cargo.toml",
        "crates/zion/src/lib.rs",
        "crates/zion/src/main.rs",
        "flake.nix",
      ],
      specs: ["specs/architecture/overview.md"],
      requireSpec: false,
    },
    "mcp-surface": {
      paths: [
        "crates/zion/src/mcp.rs",
        "crates/zion/src/api.rs",
        "crates/zion/src/schema.rs",
        "crates/zion/src/service.rs",
        "crates/zion/src/cli.rs",
        "crates/zion/src/adapters.rs",
        "crates/zion/src/metrics.rs",
      ],
      specs: ["specs/domains/mcp-surface.md"],
      requireSpec: false,
    },
    identifiers: {
      paths: [
        "crates/zion/src/model.rs",
        "crates/zion/src/store.rs",
        "crates/zion/src/transaction.rs",
        "crates/zion/src/metrics.rs",
        "crates/zion/src/json.rs",
      ],
      specs: ["specs/domains/identifiers.md"],
      requireSpec: false,
    },
    storage: {
      paths: [
        "crates/zion/src/store.rs",
        "crates/zion/src/fs.rs",
        "crates/zion/src/transaction.rs",
        "crates/zion/src/migration.rs",
      ],
      specs: ["specs/domains/storage.md"],
      requireSpec: false,
    },
    access: {
      paths: ["crates/zion/src/service.rs", "crates/zion/src/model.rs"],
      specs: ["specs/domains/access.md"],
      requireSpec: false,
    },
    learning: {
      paths: [
        "crates/zion/src/evidence.rs",
        "crates/zion/src/reflection.rs",
        "crates/zion/src/consolidation.rs",
        "crates/zion/src/prompts.rs",
        "crates/zion/src/adapters.rs",
      ],
      specs: [],
      requireSpec: false,
    },
    retrieval: {
      paths: [
        "crates/zion/src/retrieval.rs",
        "crates/zion/src/text.rs",
        "crates/zion/src/unicode_tables.rs",
      ],
      specs: [],
      requireSpec: false,
    },
  },
  bloatLimits: {
    maxLines: 300,
    maxReqs: 25,
  },
});
