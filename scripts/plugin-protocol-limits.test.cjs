const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const http = require("node:http");
const { once } = require("node:events");
const { client } = require("./plugin-runtime-smoke.cjs");
const MiB = 1024 * 1024;
const id = "test.protocol.limits";
const source = `// @baka-provider 2
module.exports={manifest:{apiVersion:2,id:'${id}',kind:'provider',name:'Limits',author:'Test',version:'1.0.0',sourceId:'limits.v1',capabilities:['entities.get']},handlers:{entities:{get:async(r,sdk)=>{
 if(r.mode==='storage'){await sdk.storage.set('large','x'.repeat(21*1024*1024));const size=(await sdk.storage.get('large')).length;await sdk.storage.remove('large');return {size};}
 if(r.mode==='http'){const response=await sdk.http.request({url:r.url,responseType:'bytes'});return {size:response.body.length/2};}
 if(r.mode==='bytes'){const data=sdk.bytes.encode('x'.repeat(17*1024*1024));return {size:data.length/2};}
 return {limits:sdk.limits,frozen:Object.isFrozen(sdk.limits)};
}}}};`;
async function main() {
 const root=fs.mkdtempSync(path.join(os.tmpdir(),'baka-protocol-limits-'));
 const service=client();
 const sockets=new Set();
 const server=http.createServer((request,response)=>{
  if(request.url==='/over'){response.writeHead(200,{'Content-Length':65*MiB});response.end();return;}
  response.writeHead(200,{'Content-Length':17*MiB});response.end(Buffer.alloc(17*MiB,97));
 });
 server.on('connection',socket=>{sockets.add(socket);socket.once('close',()=>sockets.delete(socket));});
 server.listen(0,'127.0.0.1');await once(server,'listening');
 const origin=`http://127.0.0.1:${server.address().port}`;
 const invoke=request=>service.call('invoke',{pluginId:id,capability:'entities.get',request});
 try{
  const large=source+'\n/*'+'x'.repeat(11*MiB)+'*/';
  assert.equal((await service.call('inspect',{code:large})).id,id,'plugins larger than the previous source cap are accepted');
  const escaped=source+'\n/*'+'\u0001'.repeat(3*MiB)+'*/';
  assert.ok(Buffer.byteLength(JSON.stringify(escaped))>16*MiB,'fixture crosses previous escaped-frame limit');
  assert.equal((await service.call('inspect',{code:escaped})).id,id,'escaped source fits bounded desktop transport');
  const over=source+'\n/*'+'x'.repeat(32*MiB)+'*/';
  for(const method of ['inspect','load']){
   await assert.rejects(service.call(method,{code:over,...(method==='load'?{pluginId:id,storageRoot:root}: {})}),/32 MiB|32 MB|source.*size/i);
  }
  await service.call('load',{pluginId:id,code:source,storageRoot:root,settings:{}});
  assert.deepEqual(await invoke({}),{limits:{sourceBytes:32*MiB,httpResponseBytes:64*MiB,storageBytes:256*MiB,byteOperationBytes:64*MiB,memoryBytes:1024*MiB},frozen:true});
  assert.deepEqual(await invoke({mode:'storage'}),{size:21*MiB});
  assert.deepEqual(await invoke({mode:'bytes'}),{size:17*MiB});
  assert.deepEqual(await invoke({mode:'http',url:origin+'/large'}),{size:17*MiB});
  await assert.rejects(invoke({mode:'http',url:origin+'/over'}),/64 MiB|64 MB|too large|exceed/i);
  console.log('Plugin protocol limits passed: frozen SDK capacities, source/frame admission, storage quota, large bytes/HTTP and oversized response rejection.');
 }finally{
  await service.close();for(const socket of sockets)socket.destroy();await new Promise(resolve=>server.close(resolve));fs.rmSync(root,{recursive:true,force:true});
 }
}
main().catch(error=>{console.error(error);process.exitCode=1;});
