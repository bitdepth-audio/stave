import copy,json,sys,time
from pathlib import Path
sys.path.insert(0,str(Path(__file__).parent))
import actions
def channel(track_id, name):
    return dict(id=track_id, name=name, arm=False, monitor='off',
                volume_db=-6, automation=[], inserts=[])

anvil = channel(1, 'Anvil')
anvil['inserts'] = [dict(name='Anvil', vendor='Bitdepth Audio', uid=42)]
anvil['automation'] = [dict(param={'plugin': {'insert': 42, 'index': 11}},
                            enabled=True, points=[dict(value=0.5)])]
s = dict(busy='', folder='.', selected=1,
         tracks=[anvil, channel(2, 'Halo'), channel(3, 'Vocal')])
calls=[]
def call(action='state',**kw):
 calls.append((action,dict(kw)))
 if action=='export':return {'files':[str(Path(kw['folder'])/'Main.wav')]}
 if action in ('arm','select','mixer','automation'):
  t=next(t for t in s['tracks'] if t['id']==kw['track'])
  if action=='arm':t['arm']=not t['arm']
  if action=='select':s['selected']=t['id']
  if action=='mixer' and 'monitor' in kw:t['monitor']=kw['monitor']
  if action=='mixer' and 'volume' in kw:t['volume_db']=kw['volume']
  if action=='automation':
   p=kw['param'].split(':');lane=next(l for l in t['automation'] if l['param']=={'plugin':{'insert':int(p[1]),'index':int(p[2])}})
   lane['points'][0]['value']=float(kw['points'].split(':')[1])
 return s
def run(text):return actions.execute(actions.parse(text),call)
for text in ['Pull up the tuner.', 'Please show tuner','Hey Bitdepth bring up my guitar tuner']:assert actions.parse(text)==('tuner',)
voice_before=copy.deepcopy(actions.track(s,'vocal'))
for text in ['Switch to Halo','switch to Halo','switch to Anvil']:
 result=run(text)
 assert actions.track(s,'vocal')==voice_before
 assert sum(actions.track(s,n)['arm'] for n in ['anvil','halo'])==1
 print(text,'→',result)
assert run('Select vocals')=='Selected Vocal'
assert run('set Anvil to minus fifteen')=='Anvil amp output -15 dB'
assert run('Anvil down three dB')=='Anvil amp output -18 dB'
assert run('set Anvil to -15')=='Anvil amp output -15 dB'
level=actions.track(s,'vocal')['volume_db'];run('vocals down two');assert actions.track(s,'vocal')['volume_db']==level-2
a=run('Quick mixdown');b=run('Give me a quick mix down')
assert a!=b and all(kw['main']=='on' and kw['stems']=='off' for action,kw in calls if action=='export')
assert actions.parse('I was thinking about the tuner') is None
print('PASS: tuner aliases, repeated switch, independent Vocal, amp index 11 (-15 → -18 → -15 dB), relative track fader, unique Main-only mixes.')
