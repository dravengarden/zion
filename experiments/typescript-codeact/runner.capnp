using Workerd = import "/workerd/workerd.capnp";

const config :Workerd.Config = (
  services = [
    (name = "main", worker = (
      modules = [(name = "harness.js", esModule = embed "harness.js")],
      compatibilityDate = "2026-10-05",
      bindings = [(name = "LOADER", workerLoader = ())],
      globalOutbound = "blocked"
    )),
    (name = "blocked", worker = (
      modules = [(name = "blocked.js", esModule = "export default {fetch() {throw new Error('network disabled')}}")],
      compatibilityDate = "2026-10-05"
    ))
  ],
  sockets = [(name = "http", address = "127.0.0.1:0", http = (), service = "main")]
);
