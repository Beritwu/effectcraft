"""Small P2LRT v2 writer for image2live2d's bundled square samples. No JVM or Cubism.
Intentionally scoped to per-layer PNGs, normal blending and regular non-nested Warps.
Do not pass untrusted project files. Input loaded using upstream validated Rig.
"""
from itertools import accumulate
from pathlib import Path
from struct import pack
import numpy as np
from image2live2d.backends.live2d.motion3 import motion3
from image2live2d.backends.live2d.physics3 import physics3


class Chunk(bytearray):
    def add(self, fmt, *fields):
        self.extend(pack('<' + fmt, *fields))

    def array(self, data, code=0):
        self.extend(bytes(-len(self) % 4))
        if code == 32:
            self.add('II', code, len(data))
            self.extend(data)
        else:
            arr = np.asarray(data, dtype={0: '<f4', 16: '<u2', 17: '<u4'}[code])
            self.add('II', code, arr.size)
            self.extend(arr.tobytes())

    def color(self, opacity=1):
        self.add('7f', opacity, 1, 1, 1, 0, 0, 0)


def encode(rig, directory, width, height, crop=False, guard=False):
    from PIL import Image
    strings = {}
    chunks = {key: Chunk() for key in 'STRS CANV PARM DEFM PART MESH DRAW TEXR PHYS CLIP'.split()}
    def ref(s):
        return strings.setdefault(s, len(strings))
    chunks['CANV'].add('5f', width, height, 0, 0, -1)
    params = {p.id: i for i, p in enumerate(rig.parameters)}
    ps = chunks['PARM']
    ps.add('I', len(params))
    for p in rig.parameters:
        ps.add('IIfffB', ref(p.id), ref(p.id), p.min, p.max, p.default, 1)
    xy = np.array([width, -height])
    origin = np.array([0, height])
    def links(chunk, obj, warp, scale, origin, coords, order=0, alpha=1):
        # Fold neutral contributions into the rest geometry, then write relative shapes.
        field = 'deformer_offsets' if warp else 'mesh_offsets'
        bound = []
        neutral_opacity = alpha
        base = np.array(coords, dtype=float)
        zeros = np.zeros_like(base)
        for ix, par in enumerate(rig.parameters):
            keys = sorted(par.keyforms, key=lambda k: k.value)
            if not any(obj in getattr(k, field) or obj in k.opacity_overrides for k in keys):
                continue
            ni = next(i for i,k in enumerate(keys) if k.value == par.default)
            neutral = np.array(getattr(keys[ni], field).get(obj, zeros))
            base += neutral
            if obj in keys[ni].opacity_overrides:
                neutral_opacity = keys[ni].opacity_overrides[obj]
            bound.append((ix, keys, ni, neutral))
        rest = base * scale + origin
        if chunk is None:
            return rest, neutral_opacity
        chunk.add('H', len(bound))
        for ix, keys, ni, neutral in bound:
            chunk.add('I', ix)
            chunk.array([k.value for k in keys])
            chunk.add('I', ni)
            for j, key in enumerate(keys):
                if j == ni:
                    chunk.add('B', 0)
                    continue
                delta = (np.array(getattr(key, field).get(obj, zeros)) - neutral) * scale
                op = key.opacity_overrides.get(obj, neutral_opacity)
                if not np.any(delta) and op == neutral_opacity:
                    chunk.add('B', 0)
                    continue
                chunk.add('B', 1)
                chunk.array(rest + delta if warp else delta)
                if not warp:
                    chunk.add('f', order)
                chunk.color(op)
            chunk.add('H', 0)

    defs = {}
    de = chunks['DEFM']
    de.add('I', len(rig.deformers))
    for i, d in enumerate(rig.deformers):
        if d.type.value != 'warp' or d.parent:
            raise ValueError('Only regular root warps are supported')
        grid = np.asarray(d.grid_vertices)
        lo, hi = grid.min(0), grid.max(0)
        if not np.allclose(grid, [(x,y) for y in np.linspace(lo[1],hi[1],d.grid_rows)
                                  for x in np.linspace(lo[0],hi[0],d.grid_cols)]):
            raise ValueError('Non-regular warp')
        defs[d.id] = i, 1/(hi-lo), -lo/(hi-lo)
        de.add('BIiiB', 0, ref(d.id), -1, -1, 19)
        de.color()
        de.add('IIHI', d.grid_cols-1, d.grid_rows-1, 0, 1)
        args = d.id, True, xy, origin, grid
        de.array(links(None, *args)[0])
        de.add('B', 0)
        links(de, *args)

    tex = chunks['TEXR']
    tex.add('I', len(rig.textures))
    pages = {}
    for j, t in enumerate(rig.textures):
        if Path(t.path).name != t.path:
            raise ValueError('Expected a simple PNG basename')
        file = Path(directory) / t.path
        if file.is_symlink() or not file.is_file():
            raise ValueError('Expected a regular local texture')
        data = file.read_bytes()
        a, b = t.width, t.height
        offset = np.array([0,0])
        size = np.array([a,b])
        if crop:
            from io import BytesIO
            with Image.open(file) as img:
                if img.size != (a,b) or img.mode != 'RGBA':
                    raise ValueError('Unexpected texture')
                rect = img.getchannel('A').getbbox()
                if rect:
                    x0,y0,x1,y1 = rect
                    rect = max(0,x0-2),max(0,y0-2),min(a,x1+2),min(b,y1+2)
                    offset = np.array(rect[:2])
                    cut = img.crop(rect)
                    size = np.array(cut.size)
                    out = BytesIO()
                    cut.save(out,format='PNG')
                    data = out.getvalue()
        pages[t.id] = j, np.array([a,b])/size, -offset/size
        tex.add('BII', 0, *size)
        tex.array(data, 32)
    pa, me, dr = (chunks[t] for t in ('PART','MESH','DRAW'))
    n = len(rig.parts)
    pa.add('I', n)
    me.add('I', n)
    dr.add('iiBBI', -1, 0, 0, 0, n)
    meshes = {m.part_id:m for m in rig.meshes}
    for j, p in enumerate(rig.parts):
        m = meshes[p.id]
        pid = ref(p.id)
        pa.add('IIBBiIBIB', pid,pid,1,0,p.draw_order,1,1,j,0)
        pa.add('BBIIB', 0,0,0,0,0)
        pa.color()
        pa.add('H', 0)
        dr.add('BI', 1,j)
        parent, scale, off = defs[p.parent_deformer] if p.parent_deformer else (-1,xy,origin)
        page,uvscale,uvoff = pages[p.texture_id]
        mask = []
        if guard and p.semantic_role.value in ('mouth','mouth_cavity'):
            mask = [k for k,q in enumerate(rig.parts) if q.semantic_role.value == 'face_base']
            if len(mask)!=1:
                raise ValueError('Expected just one face mask')
        me.add('IIiBBI',pid,pid,parent,0,0,len(mask))
        for k in mask:
            me.add('I',k)
        me.add('Bi',12,page)
        args = p.id,False,scale,off,m.vertices,p.draw_order,p.opacity
        rest,op = links(None,*args)
        me.array(rest)
        me.array(np.asarray(m.uvs)*uvscale+uvoff)
        me.array(m.triangles,16 if len(m.vertices)<65536 else 17)
        me.add('HBf',65535,0,p.draw_order)
        me.color(op)
        links(me,*args)

    ph = chunks['PHYS']
    settings = physics3(rig)['PhysicsSettings']
    ph.add('fI', 60, len(settings))
    kind = {'X':0,'Angle':1,'Y':2}
    for group in settings:
        ix = ref(group['Id'])
        ph.add('III',ix,ix,len(group['Input']))
        for a in group['Input']:
            ph.add('IfBB',params[a['Source']['Id']],a['Weight'],kind[a['Type']],a['Reflect'])
        ph.add('I',len(group['Output']))
        for a in group['Output']:
            ph.add('IIffBB',params[a['Destination']['Id']],a['VertexIndex'],a['Scale'],a['Weight'],kind[a['Type']],a['Reflect'])
        ph.add('I',len(group['Vertices'])-1)
        for a in group['Vertices'][1:]:
            ph.add('4f',a['Radius'],a['Mobility'],a['Delay'],a['Acceleration'])
        for k in ('Position','Angle'):
            norm = group['Normalization'][k]
            ph.add('3f',norm['Minimum'],norm['Default'],norm['Maximum'])
    cl = chunks['CLIP']
    cl.add('I',len(rig.animations))
    for i,a in enumerate(rig.animations):
        mo = motion3(a)
        cl.add('IIIffBffI',ref(f'{i:02d}-{a.name}'),ref(a.name),ref('presets'),mo['Meta']['Duration'],
               a.fps,a.loop,0,0,len(mo['Curves']))
        for c in mo['Curves']:
            seg = c['Segments']
            data = Chunk()
            index, count = 2, 0
            while index<len(seg):
                kind_id = seg[index]
                size = 6 if kind_id==1 else 2
                data.add('B'+'f'*size,kind_id,*seg[index+1:index+size+1])
                index += 1+size
                count += 1
            cl.add('IffI',params[c['Id']],seg[0],seg[1],count)
            cl.extend(data)
    ss = chunks['STRS']
    blob = [s.encode('utf-8') for s in strings]
    ss.add('I',len(blob))
    for off in accumulate(map(len,blob),initial=0):
        ss.add('I',off)
    ss.extend(b''.join(blob))
    out = Chunk()
    out.add('8sHHIIIII', b'P2LRT',2,0,0,len(chunks),32,0,0)
    out.extend(bytes(40*len(chunks)))
    for i,(tag,payload) in enumerate(chunks.items()):
        out.extend(bytes(-len(out)%16))
        size=len(payload)
        record=pack('<4sHHQQQII',tag.encode(),2 if tag=='PHYS' else 1,1,len(out),size,size,0,0)
        out[32+40*i:72+40*i]=record
        out.extend(payload)
    return bytes(out)


if __name__ == '__main__':
    from image2live2d.irr.schema import Rig
    from time import perf_counter
    for name in ('face','body'):
        rig=Rig.model_validate_json(Path(name+'.json').read_bytes())
        Path(name+'-guard.p2lrt').write_bytes(encode(rig,name,512,512,guard=True))
        for crop in (False, True):
            start=perf_counter()
            data=encode(rig,name,512,512,crop)
            dest=Path(name+('-crop' if crop else '')+'.p2lrt')
            dest.write_bytes(data)
            print(dest,len(data),round(1000*(perf_counter()-start),2),'ms')
