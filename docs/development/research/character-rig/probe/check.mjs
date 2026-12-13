import fs from 'node:fs'
import assert from 'node:assert/strict'
import {createHash} from 'node:crypto'
const hash = x => createHash('sha256').update(x).digest('hex')
const bytes=fs.readFileSync(process.argv[2]||'run.wasm')
assert.equal(hash(bytes),'6f29c627ab706b0c4215835af74b053d377e60c6867af73b08473093c79aae66')
const compiled=new WebAssembly.Module(bytes)
assert.equal(WebAssembly.Module.imports(compiled).length,0)
const agg=a=>{
  const s=[...a].sort((a,b)=>a-b)
  return [0.5,.95].map(q=>Number(s[Math.ceil(s.length*q)-1].toFixed(4)))
}
function run(name,crop){
  const r=new WebAssembly.Instance(compiled).exports
  const read=(ptr,len)=>Buffer.from(r.memory.buffer,ptr,len)
  const readf=(ptr,n)=>new Float32Array(r.memory.buffer,ptr,n)
  const str=ptr=>{const a=read(ptr,128);return a.subarray(0,a.indexOf(0)).toString()}
  const tag=name+(crop?'-crop':'')
  const input=JSON.parse(fs.readFileSync(name+'.json')), b=fs.readFileSync(tag+'.p2lrt')
  const addr=r.p2l_alloc(b.length), err=r.p2l_alloc(1024)
  read(addr,b.length).set(b)
  const load=()=>{let h=r.p2l_rig_load(addr,b.length,err,1024);assert.ok(h,str(err));return h}
  let h=load()
  const pars=input.parameters,parts=input.parts
  const n=r.p2l_mesh_count(h),m=r.p2l_parameter_count(h)
  assert.equal(n,parts.length)
  assert.equal(m,pars.length)
  assert.equal(r.p2l_clip_count(h),input.animations.length)
  const ids=input.animations.map((_,i)=>str(r.p2l_clip_id(h,i)))
  assert.equal(new Set(ids).size,ids.length)
  const ix=id=>{const k=pars.findIndex(p=>p.id===id);assert.ok(k>=0);return k}
  const set=(id,v)=>r.p2l_set_parameter(h,ix(id),v)
  const current=()=>Array.from(readf(r.p2l_parameter_current(h),m))
  const verts=j=>readf(r.p2l_mesh_vertices(h,j),2*r.p2l_mesh_vertex_count(h,j))
  const alpha=j=>r.p2l_mesh_opacity(h,j)
  const rgba=r.p2l_alloc(1024*1024*4)
  const paint=sz=>assert.ok(r.p2l_render(h,rgba,sz,sz,0,1))
  const snapshot=()=>{paint(512);return Buffer.from(read(rgba,512*512*4))}
  const pose=()=>parts.map((p,j)=>[...verts(j),alpha(j)])
  const evalPose=()=>r.p2l_evaluate(h)
  evalPose()
  const rest=pose(), visible=rest.filter(p=>p.at(-1)>0).length
  let maxDefaultError=0
  for (const [j,p] of parts.entries()){
    assert.equal(str(r.p2l_mesh_id(h,j)),p.id)
    const mesh=input.meshes.find(o=>o.part_id===p.id)
    const defaults=pars.map(pa=>pa.keyforms.find(k=>k.value===pa.default))
    const opacity=defaults.reduce((a,k)=>k.opacity_overrides[p.id]??a,p.opacity)
    assert.ok(Math.abs(alpha(j)-opacity)<1e-5)
    mesh.vertices.forEach(([x,y],i)=>{
      for(const key of defaults){const delta=key.mesh_offsets[p.id]?.[i];if(delta){x+=delta[0];y+=delta[1]}}
      maxDefaultError=Math.max(maxDefaultError,Math.abs(rest[j][2*i]-512*x),Math.abs(rest[j][2*i+1]-512*(1-y)))
    })
  }
  assert.ok(maxDefaultError<0.001)
  const first=snapshot()
  assert.ok(first.some((v,i)=>i%4===3&&v>128))
  const inactive=[],output=[]
  for (const [i,p] of pars.entries()){
    let maxDelta=0
    for(const v of [p.min,p.max]){
      r.p2l_set_parameter(h,i,v);evalPose()
      pose().forEach((arr,j)=>arr.forEach((val,k)=>{
        assert.ok(Number.isFinite(val));maxDelta=Math.max(maxDelta,Math.abs(val-rest[j][k]))
      }))
    }
    if(maxDelta<0.0001)inactive.push(p.id)
    r.p2l_set_parameter(h,i,p.default)
  }
  set('ParamEyeLOpen',0);set('ParamEyeROpen',0);evalPose()
  const closed=snapshot()
  for (const [j,p] of parts.entries())if(p.id.includes('eye_closed'))assert.equal(alpha(j),1)
  set('ParamEyeLOpen',1);set('ParamEyeROpen',1);set('ParamMouthOpenY',1);evalPose()
  const talk=snapshot()
  set('ParamAngleX',22);set('ParamAngleY',-14);set('ParamAngleZ',10);evalPose()
  const turn=snapshot()
  const frames=[first,closed,talk,turn]
  assert.equal(new Set(frames.map(hash)).size,4)
  if(!crop)fs.writeFileSync(name+'.rgba',Buffer.concat(frames))
  let diff=0,maxDiff=0
  if(crop){
    const orig=fs.readFileSync(name+'.rgba'), other=Buffer.concat(frames)
    for(let i=0;i<orig.length;i++){let d=Math.abs(orig[i]-other[i]);if(d)diff++;maxDiff=Math.max(maxDiff,d)}
  }
  const loadNew=()=>{r.p2l_rig_free(h);h=load()}
  const clipNoMotion=[]
  for(let i=0;i<ids.length;i++){
    loadNew();r.p2l_play(h,i)
    let delta=0
    for(let j=1;j<=30;j++){
      let a=input.animations[i]
      r.p2l_clip_seek(h,a.length/a.fps*j/31)
      r.p2l_update_stages(h,0,1)
      current().forEach((v,k)=>{assert.ok(Number.isFinite(v));delta=Math.max(delta,Math.abs(v-pars[k].default))})
    }
    if(delta<1e-5)clipNoMotion.push(ids[i])
  }
  function replay(){
    loadNew()
    const lanes=input.physics.map(a=>ix(a.output_param))
    let maxima=lanes.map(()=>0)
    for(let j=0;j<150;j++){
      for(const id of ['ParamAngleX','ParamAngleY','ParamAngleZ','ParamBodyAngleX','ParamBodyAngleY','ParamBodyAngleZ']){
        let p=pars.find(x=>x.id===id)
        if(p)set(id,p.max*Math.sin(j*.13+ix(id)*.2))
      }
      r.p2l_update_stages(h,1/60,16)
      const q=current()
      lanes.forEach((k,i)=>{assert.ok(Number.isFinite(q[k]));maxima[i]=Math.max(maxima[i],Math.abs(q[k]-pars[k].default))})
    }
    return [hash(snapshot()),maxima]
  }
  const a=replay(),a2=replay()
  assert.deepEqual(a,a2)
  const quiet=input.physics.filter((_,i)=>a[1][i]<1e-5).map(p=>p.output_param)
  loadNew();r.p2l_play(h,0)
  const advance=()=>r.p2l_update_stages(h,1/60,17)
  const bench=(fn,reps,warm=8)=>{
    for(let i=0;i<warm;i++)fn()
    let times=[]
    for(let i=0;i<reps;i++){const t=performance.now();fn();times.push(performance.now()-t)}
    return agg(times)
  }
  const update=bench(advance,1200,200)
  const full={}
  for (const sz of [256,512,1024])full[sz]=bench(()=>{advance();paint(sz)},100,12)
  let textureBytes=0
  const bi=r.p2l_alloc(24)
  for(let i=0;i<n;i++){
    r.p2l_texture_info(h,i,bi,bi+4,bi+8,bi+12)
    const [kind,w,height]=new Uint32Array(r.memory.buffer,bi,3)
    textureBytes+=w*height*4
  }
  return {tag,meshes:n,pars:m,clips:ids.length,visible,textureBytes,maxDefaultError,inactive,clipNoMotion,quiet,repeatHash:a[0],update,full,diff,maxDiff,sha256:hash(b)}
}
const result=[]
for(const n of ['face','body'])for(const crop of [false,true]){
  const data=run(n,crop);result.push(data);console.log(JSON.stringify(data))
}
fs.writeFileSync('check.json',JSON.stringify(result,null,2))
