import fs from 'node:fs'
import {createHash} from 'node:crypto'
import assert from 'node:assert/strict'
const hash=x=>createHash('sha256').update(x).digest('hex')
const wasm=fs.readFileSync(process.argv[2]||'run.wasm')
assert.equal(hash(wasm),'6f29c627ab706b0c4215835af74b053d377e60c6867af73b08473093c79aae66')
const r=new WebAssembly.Instance(new WebAssembly.Module(wasm)).exports
const bytes=fs.readFileSync('iki.p2lrt'),p=r.p2l_alloc(bytes.length),e=r.p2l_alloc(1024)
new Uint8Array(r.memory.buffer,p,bytes.length).set(bytes)
const h=r.p2l_rig_load(p,bytes.length,e,1024)
assert.ok(h,Buffer.from(r.memory.buffer,e,1024).toString().split('\0')[0])
const dst=r.p2l_alloc(320*320*4)
const pose=(open,mouth)=>{
  for(let i=0;i<r.p2l_parameter_count(h);i++){
    const id=Buffer.from(r.memory.buffer,r.p2l_parameter_id(h,i),100).toString().split('\0')[0]
    if(['ParamEyeLOpen','ParamEyeROpen'].includes(id))r.p2l_set_parameter(h,i,open)
    if(id==='ParamMouthOpenY')r.p2l_set_parameter(h,i,mouth)
  }
  r.p2l_evaluate(h)
  assert.ok(r.p2l_render(h,dst,320,320,0,0))
  return hash(Buffer.from(r.memory.buffer,dst,320*320*4))
}
const frames=[pose(1,0),pose(0,0),pose(1,1)]
assert.equal(new Set(frames).size,3)
const result={mesh:r.p2l_mesh_count(h),parameters:r.p2l_parameter_count(h),clips:r.p2l_clip_count(h),frames}
console.log(result)
fs.writeFileSync('psd.json',JSON.stringify(result,null,2))
