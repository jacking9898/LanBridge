// Pipe only public keys and encrypted fixtures across the Rust / Web Crypto boundary.
const fs = require('node:fs');
const vm = require('node:vm');
const {webcrypto} = require('node:crypto');
const assert = require('node:assert/strict');
const lines = require('node:readline').createInterface({input:process.stdin})[Symbol.asyncIterator]();
const wire = fs.readFileSync(__dirname+'/../src/web/seal.js','utf8');
const seal = vm.runInNewContext(wire+'\nseal',{crypto:webcrypto,TextEncoder,TextDecoder,atob,btoa,host:false,stopped:false,revision:1});
async function run(){
 const me = await seal.join();
 console.log(me);
 const fixture = JSON.parse((await lines.next()).value);
 const state = {seal:1,connected:true,partSize:4194304,generation:'interop',ownKey:me,
  devices:[],hostKey:fixture.seal.from,items:[fixture],incoming:[]};
 await seal.unlock(state,1);
 const file=state.items[0];
 assert.equal(file.name,'跨端测试.bin');
 const data=Buffer.from(fixture.block,'base64');
 assert.equal(Buffer.from(await seal.block(file.content,1,data,false)).toString(),'Rust → Web');
 data[0]^=1;
 await assert.rejects(seal.block(file.content,1,data,false));
 const task={gen:'interop',targets:[state.hostKey]};
 const clear=Buffer.from('Web → Rust');
 const {env,content}=await seal.create(task,'file',clear.length,'网页回传.bin');
 const block=Buffer.from(await seal.block(content,1,clear,true)).toString('base64');
 console.log(JSON.stringify({seal:env,block}));
}
run().catch(()=>{console.error('Web Crypto interop failed');process.exitCode=1});
