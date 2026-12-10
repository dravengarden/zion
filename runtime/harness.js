// Trusted isolate: the dynamic agent never receives broker credentials or bindings.
import { RpcTarget } from "cloudflare:workers";

export default {
  async fetch(request, env) {
    const { code, token } = await request.json();
    const pending = new Set();
    let closed = false;
    let shellWorker, shellEntry, shellBusy = false;
    const resources = [];
    async function broker(method, input) {
      if (closed) throw new Error("Execution lease closed");
      const response = await env.BROKER.fetch("http://broker/rpc", {
        method: "POST",
        headers: { "Content-Type": "application/json", Authorization: "Bearer " + token },
        body: JSON.stringify({ method, input }),
      });
      const result = await response.json();
      if (!response.ok) throw new Error(result.error + ": " + result.message);
      return result;
    }
    function track(operation) {
      if (closed) throw new Error("Execution lease closed");
      const promise = operation();
      pending.add(promise);
      // Attach both handlers so a discarded rejected RPC is still drained.
      promise.then(() => pending.delete(promise), () => pending.delete(promise));
      return promise;
    }
    class Memory extends RpcTarget {
      search(input) { return track(() => broker("search", input)); }
      read(input) { return track(() => broker("read", input)); }
      list(input) { return track(() => broker("list", input)); }
      put(input) { return track(() => broker("put", input)); }
      forget(input) { return track(() => broker("forget", input)); }
    }
    const memory = new Memory();
    class Shell extends RpcTarget {
      run(input) { return track(() => this.#invoke("run", input)); }
      exec(input) { return track(() => this.#invoke("exec", input)); }
      async #invoke(method, input) {
        // Validation/counting lives outside V8, including caught shell errors.
        await broker("shell." + method, input);
        if (shellBusy) {
          await broker("fail", { error: "shell", message: "Serialize shell calls" });
        }
        shellBusy = true;
        try {
          if (!shellWorker) {
            shellWorker = env.LOADER.load({
              compatibilityDate: "2026-10-05",
              compatibilityFlags: ["no_nodejs_compat", "no_nodejs_compat_v2"],
              mainModule: "shell.js",
              modules: { "shell.js": env.SHELL_SOURCE, "just-bash.js": env.BASH_SOURCE },
              globalOutbound: null,
            });
            shellEntry = shellWorker.getEntrypoint();
            resources.push(shellWorker, shellEntry);
          }
          const result = await shellEntry.execute(method, input, memory);
          return await broker("shell.result", { input, result });
        } catch (error) {
          await broker("fail", { error: "shell", message: String(error).slice(0, 800) });
          throw error;
        } finally {
          shellBusy = false;
        }
      }
    }
    const worker = env.LOADER.load({
      compatibilityDate: "2026-10-05",
      compatibilityFlags: ["no_nodejs_compat", "no_nodejs_compat_v2"],
      mainModule: "entry.js",
      modules: { "entry.js": env.ENTRY_SOURCE, "agent.js": code },
      globalOutbound: null,
    });
    const entry = worker.getEntrypoint();
    resources.push(worker, entry);
    try {
      const output = await entry.execute(memory, new Shell());
      // Unawaited writes are forbidden: do not race guest completion with commit.
      if (pending.size) {
        await broker("fail", { error: "cancelled", message: "Await every memory/shell call" });
      }
      closed = true;
      return Response.json({ ok: true, ...output });
    } catch (error) {
      closed = true;
      return Response.json({ ok: false, error: String(error).slice(0, 1024) });
    } finally {
      for (const resource of resources.reverse()) resource[Symbol.dispose]?.();
    }
  },
};
