import { checkAdapter } from "../../../shared/testing/channel.mjs";

checkAdapter({
  args: [
    "--print",
    "--input-format", "stream-json",
    "--output-format", "stream-json",
    "--verbose",
    "--include-partial-messages",
    "--permission-prompt-tool", "stdio",
    "--allow-dangerously-skip-permissions",
  ],
  fixture: (message, write) => {
    if (message.type === "user" && message.message.content[0].text === "你好") {
      write({type:"system",subtype:"init",session_id:"test-1",model:"local"});
      write({type:"result",subtype:"success",is_error:false,session_id:"test-1",result:"ok"});
    }
    if (message.request?.subtype === "interrupt") write({type:"result",subtype:"error_during_execution",is_error:true});
  },
});
