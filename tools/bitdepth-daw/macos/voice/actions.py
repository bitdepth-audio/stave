"""Bitdepth Voice's command interpreter. A handful of phrases run at once
through a local grammar (a fresh DAW response supplies every level and
track ID); anything else goes to Bloom's chat (POST /api/chat), which shows
the request and its reply in the chat window and says the reply aloud.

    actions.py --push-to-talk PHRASE   # held hotkey: everything is meant for Bloom
    actions.py --hands-free PHRASE     # always listening: the chat only hears
                                       # phrases that start with "Bloom" or "Bitdepth"
"""
import datetime
import json
import os
import re
import subprocess
import sys
import time
import unicodedata
import uuid
from pathlib import Path
from urllib.parse import urlencode
from urllib.error import HTTPError, URLError
from urllib.request import ProxyHandler, Request, build_opener

TUNER = 'audio.bitdepth.local-guitar-tuner'
http = build_opener(ProxyHandler({}))
API = os.environ.get('BITDEPTH_API', 'http://127.0.0.1:7350')
WAKE = re.compile(r'^\W*(?:(?:hey|okay|ok)\W+)?(?:bit\W*depth|bloom)\b\W*', re.I)

class Unknown(ValueError):
    """The grammar matched but named something the session lacks: the chat may know better."""

def api(action='state', **args):
    url = API + '/api/' + action
    if args:
        url += '?' + urlencode(args)
    method = 'GET' if action == 'state' else 'POST'
    with http.open(Request(url, method=method), timeout=1800 if action == 'export' else 8) as r:
        return json.load(r)

def clean(text):
    text = unicodedata.normalize('NFKC', text.lower()).replace('−','-')
    text = re.sub(r'(?<=\w)-(?=[a-z])',' ',text)
    text = re.sub(r'[^a-z0-9.+\- ]',' ',text).strip(' .')
    text = re.sub(r'^(?:(?:hey )?bit ?depth |please |(?:can|could) you |go ahead and )+', '',text)
    return ' '.join(text.removesuffix(' please').split())

def number(value):
    value = re.sub(r'\s*(?:decibels?|d\s?b)$','',value).strip()
    for word,sgn in [('minus ','-'),('negative ','-'),('plus ','+')]:
        if value.startswith(word): return (-1 if sgn=='-' else 1)*number(value[len(word):])
    if re.fullmatch(r'[+\-]?\d+(?:\.\d+)?',value): return float(value)
    units = 'zero one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen'.split()
    if value in units: return units.index(value)
    if value in ('a','one more'): return 1
    if ' point ' in value:
        a,b=value.split(' point ',1)
        digits=''.join(str(units.index(v)) for v in b.split() if v in units[:10])
        if len(digits)==len(b.split()) and digits: return number(a)+int(digits)/(10**len(digits))
    for tens,v in [('twenty',20),('thirty',30),('forty',40),('fifty',50),('sixty',60)]:
        if value==tens:return v
        if value.startswith(tens+' ') and value[len(tens)+1:] in units[1:10]:return v+units.index(value[len(tens)+1:])
    raise ValueError('Unrecognized level')

def parse(text):
    try:
        return grammar(clean(text))
    except ValueError:  # a level the grammar cannot read
        return None

def grammar(s):
    if re.fullmatch(r'(?:pull up|show|open|bring up)(?: the| my)?(?: guitar)? tuner',s):return ('tuner',)
    if re.fullmatch(r'(?:do |make |export |give me )?(?:a )?quick mix\s?down',s):return ('export',)
    m=re.fullmatch(r'(?:switch|change|go)(?: (?:over )?to)?(?: the)? (anvil|halo)(?: amp)?',s)
    if m:return ('switch',m[1])
    m=re.fullmatch(r'select (?:the )?(?:track )?(.+?)(?: track)?',s)
    if m:return ('select',m[1])
    m=re.fullmatch(r'(?:turn )?(.+?) (up|down)(?: by)? (.+)',s)
    if m:return ('gain',m[1],'relative',abs(number(m[3]))*(1 if m[2]=='up' else -1))
    m=re.fullmatch(r'(?:set|turn) (.+?) to (.+)',s)
    if m:return ('gain',m[1],'absolute',number(m[2]))
    return None

def track(state,name):
    aliases={'vocals':'vocal','vocal track':'vocal','overhead':'overheads','hi hats':'hats','high hats':'hats','drums':'drum notes general midi'}
    name=aliases.get(name,name)
    rows=[t for t in state['tracks'] if clean(t['name'])==name or str(t['id'])==name]
    if len(rows)>1:
        returns=[t for t in rows if t.get('plugin_input')]
        if len(returns)==1:rows=returns
    if len(rows)!=1:raise Unknown('Track unidentified: '+name)
    return rows[0]

def near(a,b): return abs(float(a)-b)<0.001

def execute(cmd,call=api):
    if cmd[0]=='tuner':
        # A channel-strip capable DAW advertises the tuner endpoint here.
        try:
            with http.open(API+'/api/channel-strip',timeout=0.5) as r:
                capable=json.load(r).get('tuner',False)
        except Exception:
            capable=False
        if capable:
            call('tuner')
            return 'Channel tuner open'
        subprocess.run(['/usr/bin/open','-b',TUNER],check=True)
        return 'Guitar Tuner open'
    state=call()
    if cmd[0]=='select':
        t=track(state,cmd[1]); result=call('select',track=t['id'])
        if result.get('selected')!=t['id']:raise ValueError('Selection did not change')
        return 'Selected '+t['name']
    if cmd[0]=='switch':
        if state['busy']=='recording':raise ValueError('Finish recording before switching guitar arms')
        target=track(state,cmd[1]);other=track(state,'halo' if cmd[1]=='anvil' else 'anvil')
        for initial,on,mode in [(other,False,'off'),(target,True,'in')]:
            current=next(t for t in state['tracks'] if t['id']==initial['id'])
            if current['arm']!=on:state=call('arm',track=current['id'])
            current=next(t for t in state['tracks'] if t['id']==initial['id'])
            if current['monitor']!=mode:state=call('mixer',track=current['id'],monitor=mode)
        for t,on,mode in [(target,True,'in'),(other,False,'off')]:
            actual=next(x for x in state['tracks'] if x['id']==t['id'])
            if actual['arm']!=on or actual['monitor']!=mode:raise ValueError('Guitar switch incomplete')
        return target['name']+' armed and monitoring'
    if cmd[0]=='export':
        folder=Path(state['folder'])/'Exports'/('Voice Mix '+datetime.datetime.now().strftime('%Y-%m-%d %H%M%S')+' '+uuid.uuid4().hex[:8])
        result=call('export',range='song',main='on',stems='off',format='24',normalize='none',folder=str(folder))
        return 'Mixdown: '+', '.join(str(p) for p in result['files'])
    _,name,mode,amount=cmd
    fader=name.endswith(' fader')
    t=track(state,name.removesuffix(' fader'));tid=t['id']
    if clean(t['name'])=='anvil' and not fader:
        inst=next((i for i in t['inserts'] if i['name']=='Anvil' and i['vendor']=='Bitdepth Audio'),None)
        if not inst:raise ValueError('Anvil insert unavailable')
        uid=inst['uid']; param={'plugin':{'insert':uid,'index':11}}
        def points(row):
            lane=next((l for l in row['automation'] if l['param']==param and l['enabled']),None)
            return lane['points'] if lane else []
        pts=points(t)
        if len(pts)>1:raise ValueError('Anvil output has changing automation')
        if pts:cur=pts[0]['value']*48-24
        elif '1' in inst.get('values',{}):cur=inst['values']['1']*48-24
        elif mode=='relative':raise ValueError('Current amp output is unavailable')
        else:cur=0
        level=cur+amount if mode=='relative' else amount
        if not -24<=level<=24:raise ValueError('Anvil output range is minus 24 to plus 24 dB')
        norm=(level+24)/48
        result=call('automation',track=tid,param=f'plugin:{uid}:11',points=f'0:{norm:.10f}')
        pts=points(next(x for x in result['tracks'] if x['id']==tid))
        if len(pts)!=1 or not near(pts[0]['value'],norm):raise ValueError('Amp output change unverified')
        return f'Anvil amp output {level:g} dB'
    level=t['volume_db']+amount if mode=='relative' else amount
    if not -90<=level<=12:raise ValueError('Requested fader level is outside the mixer range')
    result=call('mixer',track=tid,volume=level)
    actual=next(x for x in result['tracks'] if x['id']==tid)['volume_db']
    return f"{t['name']} fader {actual:g} dB"

def chat_url(text):
    """Asked by voice: Bloom speaks the reply (unless its chat's Speak menu is Off)."""
    return API+'/api/chat?'+urlencode({'text':text,'voice':'on'})

def chat(text):
    """Hand `text` to Bloom's chat window; the reply streams in there, and is spoken."""
    req=Request(chat_url(text),method='POST')
    try:
        with http.open(req,timeout=4) as r:
            json.load(r)
    except HTTPError as e:
        try: why=json.load(e).get('error') or e.reason
        except Exception: why=e.reason
        raise ValueError('Chat: '+str(why))
    except URLError:
        raise ValueError('Bloom is not running')
    return 'Asked Bloom: '+text

def handle(phrase,push_to_talk,call=api,ask=chat):
    """What to do with one recognized phrase; returns the line to show ('' for nothing)."""
    woken=WAKE.sub('',phrase) if WAKE.match(phrase) else None
    request=(woken if woken is not None else phrase).strip(' .,')
    cmd=parse(request)
    if cmd:
        try:
            return execute(cmd,call)
        except Unknown:
            pass
    if not request:
        return ''
    if push_to_talk or woken is not None:
        return ask(request)
    return ''  # hands-free and not addressed to Bloom: music, singing, talk

if __name__=='__main__':
    start=time.monotonic()
    args=sys.argv[1:]
    push=args[0]!='--hands-free' if args and args[0].startswith('--') else True
    phrase=args[-1] if args else ''
    try:
        result=handle(phrase,push)
        if result:print(f'{result}  ·  {round(1000*(time.monotonic()-start))} ms')
    except Exception as ex:
        print('Command unavailable · '+str(ex))
        sys.exit(1)
