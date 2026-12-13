import fs from 'node:fs'
import {resolve} from 'node:path'
import {pathToFileURL} from 'node:url'
const get=name=>import(pathToFileURL(resolve(process.argv[2]||'rigby','src','core',name+'.js')).href)
const [{autoRig},{Skeleton,makeAttachment,makeSlot},{transform}]=await Promise.all(['autorig','model','math'].map(get))
const input=JSON.parse(fs.readFileSync('rigby-input.json'))
function run(roles){
  const doc=new Skeleton(), alpha=new Map()
  for(const [name,x,y,w,h,b] of input){
    doc.images.push({name,path:null,width:w,height:h})
    doc.slots.push(makeSlot(name,0,makeAttachment(name,name,transform(x,y,0),w,h)))
    alpha.set(name,{width:w,height:h,data:new Uint8Array(Buffer.from(b,'base64'))})
  }
  const a=autoRig(doc,k=>alpha.get(k)??null,{roles})
  return {bones:a.bones,ik:a.ik,warnings:a.warnings,actions:doc.animations?.length,parts:a.parts.map(q=>[q.name,q.role,q.side,q.mesh])}
}
const results=[run({}),run({face_base:'head',clothing:'pelvis',eye_white_l:'eye',eye_white_r:'eye',hair_back:'hair',hair_front:'hair',hair_side:'hair'})]
fs.writeFileSync('rigby.json',JSON.stringify(results,null,2))
console.log(JSON.stringify(results))
