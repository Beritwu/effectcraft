"""The launcher gives each run a fresh workspace. Do not point at existing art."""
from image2live2d import rig_from_layer_dir, samples
from pathlib import Path
for name,fn in [('face',samples.make_sample_layers),('body',samples.make_sample_fullbody)]:
    if Path(name).exists():
        raise FileExistsError('Use a fresh working directory')
    dest=fn(name)
    rig=rig_from_layer_dir(dest)
    Path(name+'.json').write_text(rig.model_dump_json(),encoding='utf-8')
    print(name,len(rig.parts),'parts,',sum(len(m.vertices) for m in rig.meshes),'vertices,',
        len(rig.physics),'pendulums,',len(rig.animations),'clips,',len(rig.parameters),'parameters')
