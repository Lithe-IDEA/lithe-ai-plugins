import { checkAdapter } from "../../../shared/testing/channel.mjs";

checkAdapter({
  args: ["acp"],
  fixture: ({id, method, params}, write) => {
    if (method === "initialize") write({jsonrpc:"2.0",id,result:{protocolVersion:1}});
    if (method === "session/new") write({jsonrpc:"2.0",id,result:{sessionId:"local"}});
    if (method === "session/prompt" && params.prompt[0].text === "你好") {
      write({jsonrpc:"2.0",id,result:{stopReason:"end_turn"}});
    }
    if (method === "session/prompt") globalThis.pending = id;
    if (method === "session/cancel") write({jsonrpc:"2.0",id:globalThis.pending,result:{stopReason:"cancelled"}});
  },
});
