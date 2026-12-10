// Research harness: mock data only; not a production security boundary.
import { RpcTarget } from "cloudflare:workers";

class Memory extends RpcTarget {
  async search({query}) {
    return {results: [{id: "demo-1", revision: 1, title: query, body: "synthetic memory"}]};
  }
  async get(id) {
    return {id, revision: 1, body: "synthetic memory", sources: [{event: "demo", quote: "synthetic"}]};
  }
}

export default {
  async fetch(request, env) {
    const input = await request.json();
    const worker = env.LOADER.load({
      compatibilityDate: "2026-10-05",
      compatibilityFlags: ["no_nodejs_compat", "no_nodejs_compat_v2"],
      mainModule: "entry.js",
      modules: {
        "entry.js": `import { WorkerEntrypoint } from "cloudflare:workers";
          import run from "./agent.js";
          export default class extends WorkerEntrypoint {
            async execute(memory) {
              return await Promise.race([
                run(memory),
                new Promise((_, reject) => setTimeout(() => reject(new Error("soft timeout")), 50))
              ]);
            }
          }`,
        "agent.js": input.code
      },
      globalOutbound: null,
      limits: {cpuMs: 10, subRequests: 8}
    });
    const entrypoint = worker.getEntrypoint(null, {limits: {cpuMs: 10, subRequests: 8}});
    const memory = new Memory();
    try {
      return Response.json({result: await entrypoint.execute(memory)});
    } catch (error) {
      return Response.json({error: String(error)}, {status: 400});
    } finally {
      entrypoint[Symbol.dispose]?.();
      worker[Symbol.dispose]?.();
    }
  }
};
