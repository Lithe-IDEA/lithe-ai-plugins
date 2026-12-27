import { checkAdapter } from "../../../shared/testing/channel.mjs";

checkAdapter({
  args: ["--mode", "rpc"],
  fixture: ({type, message, id}, write) => {
    if (type === "get_state") write({id,type:"response",command:type,success:true,data:{sessionId:"local"}});
    if (type === "prompt") {
      write({id,type:"response",command:type,success:true,data:{disposition:"started"}});
      if (message === "你好") write({type:"agent_settled",aborted:false});
    }
    if (type === "abort") write({type:"agent_settled",aborted:true});
  },
});

checkAdapter({
  agentID: "omp",
  args: ["--mode", "rpc"],
  fixture: ({type, message, id}, write) => {
    const end = status => {
      write({type:"prompt_result",id:"prompt",agentInvoked:true,status,sessionSettled:true});
      write({type:"session_settled"});
    };
    if (type === "get_state") write({id,type:"response",command:type,success:true,data:{sessionId:"local"}});
    if (type === "prompt") {
      write({id,type:"response",command:type,success:true});
      if (message === "你好") end("completed");
    }
    if (type === "abort") end("aborted");
  },
});
