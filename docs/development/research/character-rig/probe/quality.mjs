import fs from 'node:fs'
import {createHash} from 'node:crypto'
import assert from 'node:assert/strict'
const bytes=fs.readFileSync(process.argv[2]||'run.wasm')
assert.equal(createHash('sha256').update(bytes).digest('hex'),'6f29c627ab706b0c4215835af74b053d377e60c6867af73b08473093c79aae66')
const compiled=new WebAssembly.Module(bytes)
function load(tag){
  const r=new WebAssembly.Instance(compiled).exports
  const name=tag.split('-')[0], rig=JSON.parse(fs.readFileSync(name+'.json'))
  const b=fs.readFileSync(tag+'.p2lrt'), addr=r.p2l_alloc(b.length), err=r.p2l_alloc(1024)
  new Uint8Array(r.memory.buffer,addr,b.length).set(b)
  const h=r.p2l_rig_load(addr,b.length,err,1024)
  assert.ok(h)
  const rgba=r.p2l_alloc(512*512*4)
  const paint=()=>{
    assert.ok(r.p2l_render(h,rgba,512,512,0,0))
    return Buffer.from(new Uint8Array(r.memory.buffer,rgba,512*512*4))
  }
  function pose(params={},roles=null){
    rig.parameters.forEach((p,i)=>r.p2l_set_parameter(h,i,params[p.id]??p.default))
    rig.parts.forEach((p,i)=>r.p2l_set_part_opacity(h,i,!roles||roles.includes(p.semantic_role)?1:0))
    r.p2l_evaluate(h)
    return paint()
  }
  return {pose,paint,r,h,rig}
}
function pixelDiff(a,b){
  let count=0,total=0,max=0,big=0
  for(let i=0;i<a.length;i++){
    let d=Math.abs(a[i]-b[i])
    if(d)count++
    if(d>1)big++
    max=Math.max(d,max)
    total+=d
  }
  return {channels:count,aboveOne:big,max,mae:total/a.length}
}
function overflow(active,params){
  const face=active.pose(params,['face_base'])
  const mouth=active.pose(params,['mouth','mouth_cavity'])
  let leak=0,covered=0
  for(let i=3;i<face.length;i+=4){
    if(mouth[i]>=128){covered++;if(face[i]<128)leak++}
  }
  return [leak,covered]
}
function test(name){
  const full=load(name), cropped=load(name+'-crop'), guarded=load(name+'-guard')
  const settings=[{}, {ParamEyeLOpen:0,ParamEyeROpen:0}, {ParamMouthOpenY:1},
    {ParamMouthOpenY:1,ParamAngleX:22,ParamAngleY:-14,ParamAngleZ:10}]
  const trim=pixelDiff(...[full,cropped].map(o=>Buffer.concat(settings.map(p=>o.pose(p)))))
  const mouthOverflow=settings.map(p=>[overflow(full,p),overflow(guarded,p)])
  const sweep=Array.from({length:11},(_,k)=>overflow(full,{ParamMouthOpenY:k/10})[0])
  // Fixed-rate physics, compared with a jump which only sets the animation time.
  const a=load(name), b=load(name)
  const idx=a.rig.animations.findIndex(q=>q.name==='head_shake')
  assert.ok(idx>=0)
  const values=o=>Array.from(new Float32Array(o.r.memory.buffer,o.r.p2l_parameter_current(o.h),o.rig.parameters.length))
  const drive=(o,time)=>{o.r.p2l_clip_seek(o.h,time);o.r.p2l_update_stages(o.h,0,1);return values(o)}
  const cache=[],frames=[]
  for(const o of [a,b])o.r.p2l_play(o.h,idx)
  for(let t=1;t<=120;t++){
    a.r.p2l_update_stages(a.h,1/60,17)
    cache.push(values(a))
    if([13,37,55,72,89,116].includes(t))frames.push([t,a.r.p2l_clip_time(a.h),a.paint()])
  }
  const c=load(name)
  const jump=frames.reverse().map(([t,time,frame])=>{
    const direct=drive(b,time)
    const noPhys=pixelDiff(frame,b.paint())
    const target=cache[t-1]
    target.forEach((v,i)=>c.r.p2l_set_parameter(c.h,i,v))
    c.r.p2l_evaluate(c.h)
    const baked=pixelDiff(frame,c.paint())
    assert.equal(baked.channels,0)
    return {frame:t,skip_physics:noPhys.channels,baked:baked.channels}
  })
  return {name,trim,mouthOverflow,sweep,jump}
}
const results=['face','body'].map(test)
console.log(JSON.stringify(results,null,2))
fs.writeFileSync('quality.json',JSON.stringify(results,null,2))
