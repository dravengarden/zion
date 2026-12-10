// Synthetic compatibility probe. This is not a production broker or sandbox.
import { RpcTarget } from "cloudflare:workers";

class Memory extends RpcTarget {
  async search({query}) {
    return {results: [
      {id: "demo-release", revision: 1, title: "Release", query},
      {id: "demo-gate", revision: 2, title: "Verification", query}
    ]};
  }
}

export default {
  async fetch(request, env) {
    const {code, withShell = true} = await request.json();
    const worker = env.LOADER.load({
      compatibilityDate: "2026-10-05",
      compatibilityFlags: ["no_nodejs_compat", "no_nodejs_compat_v2"],
      mainModule: "entry.js",
      modules: {
        "entry.js": `import { WorkerEntrypoint } from "cloudflare:workers";
          import run from "./agent.js";
          export default class extends WorkerEntrypoint {
            async execute(memory) {
              let bash;
              async function getBash() {
                if (bash) return bash;
                const { Bash, defineCommand } = await import("./just-bash.js");
                const matrix = defineCommand("matrix", async args => {
                  if (args[0] !== "search") {
                    return {stdout: "", stderr: "probe supports search only", exitCode: 2};
                  }
                  const found = await memory.search({query: args[1] ?? ""});
                  return {stdout: JSON.stringify(found) + "\\n", stderr: "", exitCode: 0};
                });
                bash = new Bash({
                  cwd: "/scratch",
                  files: {"/scratch/seed.txt": "alpha\\nbeta\\nalpha\\n"},
                  customCommands: [matrix],
                  executionLimitProfile: "hardened",
                  executionLimits: {
                    maxCommandCount: 100, maxLoopIterations: 100,
                    maxOutputSize: 65536, maxFileSystemBytes: 1048576,
                    maxExecutionTimeMs: 200
                  }
                });
                return bash;
              }
              const shell = {run: async input => {
                const result = await (await getBash()).exec(input.script, {
                  stdin: input.stdin ?? "", ...(input.args ? {args: input.args} : {})
                });
                return {stdout: result.stdout, stderr: result.stderr, exitCode: result.exitCode};
              }};
              return await run({memory, shell});
            }
          }`,
        "agent.js": code,
        ...(withShell ? {"just-bash.js": env.BASH_SOURCE} : {})
      },
      globalOutbound: null
    });
    const entrypoint = worker.getEntrypoint();
    try {
      return Response.json({result: await entrypoint.execute(new Memory())});
    } catch (error) {
      return Response.json({error: String(error)}, {status: 400});
    } finally {
      entrypoint[Symbol.dispose]?.();
      worker[Symbol.dispose]?.();
    }
  }
};
