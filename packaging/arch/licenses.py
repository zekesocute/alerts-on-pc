"""Copy upstream license and notice texts for Cargo dependency inventory."""
import json, pathlib, sys, shutil
meta=json.load(open(sys.argv[1]))
root=pathlib.Path(sys.argv[2]); root.mkdir(parents=True)
for p in meta['packages']:
    if not p.get('source'):
        continue
    src=pathlib.Path(p['manifest_path']).parent
    out=root/(p['name']+'-'+p['version']); out.mkdir()
    matches=[f for f in src.iterdir() if f.is_file() and f.name.lower().startswith(('license','licence','copying','notice','copyright','third-party','third_party'))]
    for f in matches:
        shutil.copy2(f,out/f.name)
    (out/'DECLARED-LICENSE.txt').write_text(str(p.get('license'))+'\n')
    if not matches and p['name']!='r-efi': # target-specific UEFI crate not linked on Linux
        raise SystemExit(f'Missing upstream license file: {p["name"]}')
