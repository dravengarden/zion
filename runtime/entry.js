import { WorkerEntrypoint } from "cloudflare:workers";

export default class extends WorkerEntrypoint {
  async execute(memory, shell) {
    const logs = [];
    let bytes = 0;
    const stringify = JSON.stringify.bind(JSON);
    const encode = new TextEncoder();
    const log = (...values) => {
      const line = values.map(v => typeof v === "string" ? v : stringify(v)).join(" ");
      bytes += encode.encode(line).length;
      if (bytes > 4096) throw new Error("Console output exceeds 4 KiB");
      logs.push(line);
    };
    for (const name of ["log", "info", "warn", "error", "debug"]) console[name] = log;
    const { default: run } = await import("./agent.js");
    if (typeof run !== "function") throw new Error("Module must export a default async function");
    let active = 0;
    const wrap = (target, names) => Object.freeze(Object.fromEntries(names.map(name => [name, input => {
      active++;
      return target[name](input).then(value => { active--; return value; }, error => { active--; throw error; });
    }])));
    const value = await run(Object.freeze({
      memory: wrap(memory, ["search", "read", "list", "put", "forget"]),
      shell: wrap(shell, ["run", "exec"]),
    }));
    if (active) throw new Error("Await every memory/shell call before returning");
    return { value: value === undefined ? null : value, logs };
  }
}
