import { checkAdapter } from "../../../shared/testing/channel.mjs";

checkAdapter({
  args: ["app-server", "--listen", "stdio://"],
  fixture: ({id, method, params}, write) => {
    const threadId = "019ac8f2-0000-7000-8000-000000000001";
    if (method === "initialize") write({id,result:{}});
    if (method === "thread/start") write({id,result:{thread:{id:threadId},model:"local"}});
    if (method === "turn/start") {
      write({id,result:{turn:{id:"t1"}}});
      if (params.input[0].text === "你好") write({method:"turn/completed",params:{threadId,turn:{id:"t1",status:"completed",items:[]}}});
    }
    if (method === "turn/interrupt") write({method:"turn/completed",params:{threadId,turn:{id:"t1",status:"interrupted",items:[]}}});
  },
});
