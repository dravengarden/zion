# Assets are relative to this file so etc/zion/ and legacy etc/matrix/
# runtime layouts both use the same configuration and socket paths.
using Workerd = import "/workerd/workerd.capnp";

const config :Workerd.Config = (
  services = [
    (name = "main", worker = (
      modules = [(name = "harness.js", esModule = embed "harness.js")],
      compatibilityDate = "2026-10-05",
      compatibilityFlags = ["no_nodejs_compat", "no_nodejs_compat_v2"],
      bindings = [
        (name = "LOADER", workerLoader = ()),
        (name = "BROKER", service = "broker"),
        (name = "ENTRY_SOURCE", text = embed "entry.js"),
        (name = "SHELL_SOURCE", text = embed "shell.js"),
        (name = "BASH_SOURCE", text = embed "just-bash.js")
      ],
      globalOutbound = "blocked"
    )),
    (name = "blocked", worker = (
      modules = [(name = "blocked.js", esModule = "export default {fetch() {throw new Error('Network disabled')}}")],
      compatibilityDate = "2026-10-05"
    )),
    (name = "broker", external = (address = "unix:/bridge/broker.sock", http = ()))
  ],
  sockets = [(name = "http", address = "unix:/bridge/worker.sock", http = (), service = "main")]
);
