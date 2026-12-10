import { WorkerEntrypoint } from "cloudflare:workers";
import { Bash, defineCommand } from "./just-bash.js";

// A separate lazy isolate owns one bounded, disposable in-memory filesystem.
let bash;
let currentMemory;
export default class extends WorkerEntrypoint {
  async execute(method, input, memory) {
    currentMemory = memory;
    if (!bash) {
      const memoryCommand = async (args, context) => {
        const [operation, ...rest] = args;
        if (!["search", "read", "list"].includes(operation)) {
          return { stdout: "", stderr: "Use zion search|read|list [--json JSON]\n", exitCode: 2 };
        }
        let payload;
        if (rest[0] === "--json" && rest.length === 2) payload = JSON.parse(rest[1]);
        else if (rest[0] === "--stdin" && rest.length === 1) payload = JSON.parse(context.stdin);
        else if (operation === "search" && rest.length) payload = { query: rest.join(" ") };
        else if (operation === "list" && !rest.length) payload = {};
        else return { stdout: "", stderr: "Expected query or --json JSON or --stdin\n", exitCode: 2 };
        const result = await currentMemory[operation](payload);
        return { stdout: JSON.stringify(result) + "\n", stderr: "", exitCode: 0 };
      };
      bash = new Bash({
        cwd: "/scratch",
        files: { "/scratch/.zion-scratch": "Disposable execution scratch.\n" },
        customCommands: [
          defineCommand("zion", memoryCommand),
          defineCommand("matrix", memoryCommand), // Legacy CodeAct scripts.
        ],
        executionLimitProfile: "hardened",
        executionLimits: {
          maxCommandCount: 100, maxLoopIterations: 100, maxWorkUnits: 10000,
          maxOutputSize: 65536, maxFileSystemBytes: 1048576,
          maxInputBytes: 1048576, maxLiveBytes: 8388608, maxArrayElements: 10000,
          maxTraversalEntries: 1024, maxTraversalDepth: 32, maxGlobOperations: 4096,
          maxSourceBytes: 16384, maxExecutionTimeMs: 500,
        },
      });
    }
    const quote = value => "'" + value.replaceAll("'", "'\\''") + "'";
    const script = method === "run" ? input.script : [input.command, ...input.args].map(quote).join(" ");
    const result = await bash.exec("set -o pipefail\n" + script, { stdin: input.stdin ?? "" });
    return { stdout: result.stdout, stderr: result.stderr, exitCode: result.exitCode, truncated: false };
  }
}
