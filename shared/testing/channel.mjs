// Run from a plugin directory after cargo build. The real SDK backend talks
// to a scripted Core over stdio, with two independent manager channels. The
// fixtures handle all prompts. ADAPTER_CHECK_VERSION opts into --version only.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";
import { manifest } from "../scripts/plugin.mjs";

const { point, version, provider, data } = manifest.pluginExtensions.extensions[0];
const context = { contextID: "w", generation: 1 };
const hello = { capabilities: { experimental: { litheFunctions: { versions: [0] }, litheLogging: { versions: [0] } } } };
const rpc = (method, params, id) => ({ jsonrpc: "2.0", id, method, params });
const alive = (pid) => {
  try { process.kill(pid, 0); return true; } catch { return false; }
};

// agentID names the agent to check when the plugin has several.
export function checkAdapter({ agentID, fixture, args, history }) {
  const agent = data.agents.find(({ id }) => id === (agentID ?? data.agents[0].id));
  test(`${agent.id} · SDK channels and local CLI`, { timeout: 30000 }, async () => {
    const cwd = mkdtempSync(resolve(".adapter-test-"));
    const executable = resolve(cwd, "fixture");
    let tool = executable, probe = "ok";
    const record = resolve(cwd, "record");
    const token = "local-only-environment";
    if (fixture) {
      writeFileSync(executable, `#!${process.execPath}\n` + `
        const { appendFileSync } = require('node:fs');
        if (process.argv[2] === '--version' && process.env.PROBE === 'wait') {
          appendFileSync('record', JSON.stringify({probe:process.pid})+'\\n');
          setInterval(()=>{}, 10000);
          return;
        }
        if (process.argv[2] === '--version') { console.log('1.2.3'); process.exit(process.env.PROBE === 'fail' ? 1 : 0); }
        const record = value => appendFileSync('record', JSON.stringify(value)+'\\n');
        const child = require('node:child_process').spawn(process.execPath, ['-e', 'setInterval(()=>{}, 10000)'], {stdio:['ignore','inherit','ignore']});
        record({pid:process.pid, descendant:child.pid, args:process.argv.slice(2), env:process.env.LOCAL_ONLY});
        const write = value => console.log(JSON.stringify(value));
        const answer = (${fixture.toString()});
        require('node:readline').createInterface({input:process.stdin}).on('line', line => {
          const input = JSON.parse(line); record({pid:process.pid, input});
          if (line.includes('crash-now')) process.exit(7);
          answer(input, write);
        });`, { mode: 0o700 });
    }
    const records = () => {
      try { return readFileSync(record, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)); }
      catch (e) { if (e.code === "ENOENT") return []; throw e; }
    };
    const backend = spawn(resolve(process.env.CARGO_TARGET_DIR ?? "backend/target", "debug/backend"), [], {
      cwd, env: { HOME: cwd, XDG_CONFIG_HOME: cwd, PATH: process.env.PATH }, stdio: ["pipe", "pipe", "pipe"],
    });
    const exited = once(backend, "exit");
    let failure, bytes = Buffer.alloc(0), next = 1, trusted = true, missing = false, resolved = 0;
    const replies = [], events = [], logs = [];
    const send = (message) => {
      const text = JSON.stringify(message);
      backend.stdin.write(`Content-Length: ${Buffer.byteLength(text)}\r\n\r\n${text}`);
    };
    const channel = (channelID, message) => send(rpc("lithe/host/channels/didReceive", { channelID, text: JSON.stringify(message) }));
    const close = channelID => send(rpc("lithe/host/channels/didClose", { channelID, code: "plugin.channel.closed", message: "Closed" }));
    const receive = ({ id, method, params, result }) => {
      const reply = result => send({ jsonrpc: "2.0", id, result });
      if (!method) { replies.push({ id, result }); return; }
      if (method === "lithe/log") { logs.push(params); return; }
      if (method === "lithe/host/workspace/listContexts") {
        return reply({ revision: 1, contexts: [{ ...context, trusted, authority: {kind:"local"}, folders: [{rootID:"root", path:cwd}] }] });
      }
      if (method === "lithe/host/tools/resolve") {
        resolved++;
        assert.deepEqual(params, { tool: agent.tool, context });
        if (missing) return send({jsonrpc:"2.0", id, error:{code:-32025, message:"Not installed", data:{details:{reason:"notFound"}}}});
        return reply({ executable:tool, environment: { LOCAL_ONLY: token, PROBE:probe } });
      }
      if (method === "lithe/host/channels/close") return reply(null);
      assert.equal(method, "lithe/host/channels/send");
      const {channelID, text} = params;
      if (data.cli) assert.ok(!text.includes(token) && !text.includes(executable));
      const msg = JSON.parse(text);
      reply(null);
      if (!msg.method) { replies.push({channelID, ...msg}); return; }
      assert.equal(msg.method, "lithe/host/agents/report");
      assert.equal(msg.params.session, "same-session");
      for (const event of msg.params.events) events.push({channelID, ...event});
      channel(channelID, {jsonrpc:"2.0", id:msg.id, result:{}});
    };
    backend.stdin.on("error", e => { failure = e; });
    backend.stderr.on("data", () => { failure = Error("unexpected stderr"); });
    backend.stdout.on("data", chunk => {
      bytes = Buffer.concat([bytes, chunk]);
      try {
        for (;;) {
          const end = bytes.indexOf("\r\n\r\n");
          if (end < 0) return;
          const size = Number(/^Content-Length: (\d+)$/.exec(bytes.toString("ascii",0,end))[1]);
          if (bytes.length < end + 4 + size) return;
          const body = bytes.subarray(end + 4, end + 4 + size);
          bytes = bytes.subarray(end + 4 + size);
          receive(JSON.parse(body));
        }
      } catch (error) { failure = error; }
    });
    async function wait(find, name) {
      const deadline = performance.now() + 4000;
      do {
        if (failure) throw failure;
        const value = find();
        if (value) return value;
        if (backend.exitCode !== null) throw Error(`backend exited waiting for ${name}`);
        await delay(10);
      } while (performance.now() < deadline);
      throw Error(`timeout: ${name}, events=${JSON.stringify(events)}, logs=${JSON.stringify(logs)}`);
    }
    async function request(channelID, method, params) {
      const id = next++;
      const message = rpc(method, params, id);
      if (channelID) channel(channelID, message); else send(message);
      return wait(() => replies.find(r => r.id === id && r.channelID === channelID), method);
    }
    const call = (functionID, params, ch = "a") => request(ch, "lithe/function/invoke", {functionID, operationID:"", params});
    const notice = (ch, event, params = {}) => channel(ch, rpc(`lithe/host/agents/did${event}`, {session:"same-session", ...params}));
    const untilGone = ({pid, descendant}) => wait(() => !alive(pid) && !alive(descendant), "process group exit");
    try {
      assert.ok((await request(undefined, "initialize", hello)).result);
      send(rpc("initialized", {}));
      for (const channelID of ["a", "b"]) {
        send(rpc("lithe/host/channels/didOpen", {channelID, pluginID:provider.id, point, version}));
        const init = await request(channelID,"initialize", channelID === "a" ? hello : {capabilities:{experimental:{litheFunctions:{versions:[0]}}}});
        const { functions, version: v } = init.result.capabilities.experimental.litheFunctions;
        assert.equal(v, 0);
        const ids = functions.map(f => f.id);
        for (const source of agent.sessionSources) {
          for (const fn of [source.scan, source.read, source.convert].filter(Boolean)) assert.ok(ids.includes(fn), fn);
        }
        assert.equal(ids.includes("agentAdapter.cli"), !!fixture);
        assert.equal(ids.includes("agentAdapter.lease"), !!fixture);
        assert.equal(ids.includes("agentAdapter.resolveTool"), !fixture);
        assert.ok(!ids.some(id => id.endsWith(".launch")));
        channel(channelID, rpc("initialized", {}));
      }
      if (history) {
        const lookup = () => call("agentAdapter.resolveTool", {tool:agent.tool,context});
        assert.equal((await lookup()).result.executable, executable);
        missing = true;
        assert.equal((await lookup()).error.data.code, "tool.notFound");
        close("a");
        await history((fn, params) => call(fn, params, "b"), cwd);
        close("b");
      } else {
        const start = {agentID:agent.id,cwd};
        const query = {version:1, method:"cli/status", agentID:agent.id, context};
        const cli = extra => call("agentAdapter.cli", {...query,...extra});
        assert.ok((await cli({context:{...context,generation:2}})).error);
        assert.ok((await cli({method:"cli/update",target:"unsafe"})).error);
        trusted = false;
        assert.ok((await cli()).error);
        assert.equal(resolved, 0);
        assert.ok((await cli({agentID:"other"})).error);
        assert.ok((await cli({version:2})).error);
        trusted = true;
        missing = true;
        assert.deepEqual((await cli()).result, {version:1,state:"missing"});
        missing = false;
        assert.deepEqual((await cli()).result, {version:1,state:"ready",current:"1.2.3"});
        assert.deepEqual((await call("agentAdapter.lease",start)).result, {executable:{kind:"tool",tool:agent.tool},arguments:[]});
        probe = "wait";
        const pendingID = next;
        const pending = cli();
        const { probe: pid } = await wait(() => records().find(r => r.probe), "probe started");
        channel("a", rpc("$/cancelRequest", {id:pendingID}));
        assert.equal((await pending).error.code, -32800);
        await wait(() => !alive(pid), "probe reaped");
        probe = "fail";
        assert.ok((await cli()).error, "version text from failed command must not count");
        probe = "ok";
        // Optional smoke against a real local --version, never a prompt.
        if (process.env.ADAPTER_CHECK_VERSION) {
          tool = resolve(process.env.ADAPTER_CHECK_VERSION);
          const actual = await cli();
          assert.equal(actual.result?.state, "ready");
          assert.match(actual.result.current, /^[a-zA-Z0-9][a-zA-Z0-9.+_-]{0,63}$/);
          console.log(agent.id, actual.result.current);
          tool = executable;
        }
        const children = [];
        for (const ch of ["a", "b"]) {
          notice(ch, "Start", start);
          notice(ch, "Prompt", {turn:1, text:"你好"});
          const end = await wait(() => events.find(e => e.channelID === ch && e.kind === "turnEnded" && e.turn === 1), "translated turn");
          assert.equal(end.reason, "completed");
          const child = records().filter(r => r.args).at(-1);
          assert.deepEqual(child.args, args);
          assert.equal(child.env, token);
          assert.ok(records().some(r => r.pid === child.pid && JSON.stringify(r.input ?? {}).includes("你好")));
          children.push(child);
        }
        assert.notEqual(children[0].pid, children[1].pid);
        close("a");
        await untilGone(children[0]);
        assert.ok(alive(children[1].pid));
        notice("b", "Prompt", {turn:2, text:"stay-open"});
        await wait(() => records().some(r => JSON.stringify(r).includes("stay-open")), "second prompt");
        notice("b", "Cancel", {turn:2});
        const cancelled = await wait(() => events.find(e => e.channelID === "b" && e.kind === "turnEnded" && e.turn === 2), "cancel one turn");
        assert.equal(cancelled.reason, "cancelled");
        assert.ok(alive(children[1].pid));
        notice("b", "Prompt", {turn:3, text:"crash-now"});
        const failed = await wait(() => events.find(e => e.kind === "turnEnded" && e.turn === 3), "unexpected exit");
        assert.equal(failed.reason, "failed");
        await untilGone(children[1]);
        notice("b", "Exit");
        notice("b", "Start", start);
        notice("b", "Prompt", {turn:4,text:"你好"});
        await wait(() => events.find(e => e.kind === "turnEnded" && e.turn === 4), "new session");
        const restarted = records().filter(r => r.args).at(-1);
        notice("b", "Exit");
        await untilGone(restarted);
        notice("b", "Start", start);
        notice("b", "Prompt", {turn:5,text:"trust-check"});
        await wait(() => records().some(r => JSON.stringify(r).includes("trust-check")), "prompt before revocation");
        trusted = false;
        send(rpc("lithe/host/workspace/didChangeContexts", {revision:2}));
        await untilGone(records().filter(r => r.args).at(-1));
        const end = await wait(() => events.find(e => e.channelID === "b" && e.kind === "turnEnded" && e.turn === 5), "interrupted turn");
        assert.equal(end.reason, "failed");
        close("b");
        assert.ok(!logs.some(l => l.operation === "agentAdapter.cli" && l.kind === "operationFinished"));
        assert.ok(logs.some(l => l.operation === "agentAdapter.cli" && l.kind === "operationFailed"));
      }
      assert.ok(!JSON.stringify(logs).includes(token));
      await request(undefined,"shutdown", null);
      send(rpc("exit", {}));
      await wait(() => backend.exitCode !== null, "exit");
      assert.equal(backend.exitCode, 0);
    } finally {
      if (backend.exitCode === null) backend.stdin.end();
      const timer = setTimeout(() => backend.kill("SIGKILL"), 2000);
      try { await exited; } finally { clearTimeout(timer); }
      for (const {pid,descendant} of records().filter(r => r.args)) {
        for (const id of [pid, descendant]) if (alive(id)) process.kill(id,"SIGKILL");
      }
      rmSync(cwd, {recursive:true,force:true});
    }
  });
}
