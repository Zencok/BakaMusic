// Generated-source adapter only. Compatibility globals belong to this converted
// package's isolated QuickJS context; ordinary V2 packages do not install them.
function createLegacyLxAdapter(original, info) {
  let session;
  // Capture the native timers before publishing LX wrappers on this context.
  const nativeSetTimeout=setTimeout,nativeClearTimeout=clearTimeout;
  const desktopUserAgent=typeof __baka==='object'&&typeof __baka.lx_user_agent==='string'?__baka.lx_user_agent:'Needle/3.2.0';
  // Parameters would collide with top-level lexical bindings in unchanged sources.
  const evaluate = new Function(original);
  function initialize(sdk) {
    let handler, initialized=false, updateAlertSent=false, resolveReady, rejectReady;
    const ready=new Promise((resolve,reject)=>{resolveReady=resolve;rejectReady=reject;});
    const sources=Object.create(null), pending=new Set(), timers=new Map();
    let timerSequence=0;
    const delay=(fn,ms=0,...args)=>{
      if(typeof fn!=='function')throw Error('callback required a function');
      if(typeof ms!=='number'||ms<0||!Number.isFinite(ms))throw Error('timeout required a number');
      if(timerSequence>90000000000)throw Error('max timeout');
      const id=timerSequence++,token={native:null};
      const schedule=remaining=>{
        const chunk=Math.min(60000,remaining);
        token.native=nativeSetTimeout(()=>{
          if(!timers.has(id))return;
          if(remaining>chunk){schedule(remaining-chunk);return;}
          timers.delete(id);fn(...args);
        },chunk);
      };
      timers.set(id,token);schedule(parseInt(ms));return id;
    };
    const cancel=id=>{const token=timers.get(id);if(token){timers.delete(id);nativeClearTimeout(token.native);}};
    const interval=(fn,ms,...args)=>{
      const token={active:true,id:null};
      const tick=()=>{if(token.active){fn(...args);if(token.active)token.id=delay(tick,ms);}};
      token.id=delay(tick,ms); return token;
    };
    const clearInterval=token=>{if(token){token.active=false;cancel(token.id);}};
    // Console calls are diagnostics, including for scripts that use grouping or
    // pass circular objects. They must never abort initialization/playback.
    let logWindow=Date.now(), logCount=0;
    const print=(level,args)=>{
      const now=Date.now();if(now-logWindow>=1000){logWindow=now;logCount=0;}if(logCount++>=20)return;
      try{sdk.log[level](args.map(value=>{
        try{return typeof value==='string'?value:JSON.stringify(value)??String(value);}catch(_){return '[unprintable]';}
      }).join(' ').slice(0,2000));}catch(_){}
    };
    const counters=new Map(), clocks=new Map();
    const consoleApi={};
    for(const [method,level] of Object.entries({log:'info',info:'info',debug:'debug',warn:'warn',error:'error',trace:'debug',dir:'info',dirxml:'info',table:'info',group:'info',groupCollapsed:'info'}))consoleApi[method]=(...args)=>print(level,args);
    for(const method of ['groupEnd','clear','profile','profileEnd','timeStamp'])consoleApi[method]=()=>{};
    consoleApi.assert=(condition,...args)=>{if(!condition)print('error',['Assertion failed:',...args]);};
    consoleApi.count=(label='default')=>{label=String(label);const value=(counters.get(label)||0)+1;if(counters.size<256||counters.has(label))counters.set(label,value);print('info',[label+': '+value]);};
    consoleApi.countReset=(label='default')=>{counters.delete(String(label));};
    consoleApi.time=(label='default')=>{label=String(label);if(clocks.size<256&&!clocks.has(label))clocks.set(label,Date.now());};
    consoleApi.timeLog=(label='default',...args)=>{label=String(label);if(clocks.has(label))print('info',[label+': '+(Date.now()-clocks.get(label))+' ms',...args]);};
    consoleApi.timeEnd=(label='default')=>{consoleApi.timeLog(label);clocks.delete(String(label));};
    class Bytes extends Uint8Array {
      static from(value,encoding='utf8') {
        if(typeof value==='string') {
          const enc=String(encoding).toLowerCase();
          let hex;
          if(enc==='binary'||enc==='latin1'||enc==='ascii') hex=Array.from(value,c=>(c.charCodeAt(0)&255).toString(16).padStart(2,'0')).join('');
          else hex=sdk.bytes.encode(value,enc==='utf-8'?'utf8':enc);
          return new Bytes((hex.match(/../g)||[]).map(v=>parseInt(v,16)));
        }
        if(value instanceof ArrayBuffer) return new Bytes(value.slice(0));
        if(ArrayBuffer.isView(value)) return new Bytes(new Uint8Array(value.buffer,value.byteOffset,value.byteLength));
        if(Array.isArray(value)) return new Bytes(value);
        if(value&&value.type==='Buffer'&&Array.isArray(value.data))return new Bytes(value.data);
        throw new TypeError('LX buffer input is invalid');
      }
      static alloc(size,fill=0){if(!Number.isSafeInteger(size)||size<0||size>16777216)throw Error('LX buffer exceeds limit');return new Bytes(size).fill(fill);}
      static isBuffer(value){return value instanceof Bytes;}
      static concat(values){const length=values.reduce((n,v)=>n+v.length,0),out=Bytes.alloc(length);let offset=0;for(const v of values){out.set(v,offset);offset+=v.length;}return out;}
      toString(encoding='utf8',start=0,end=this.length){
        const value=Uint8Array.prototype.slice.call(this,start,end),enc=String(encoding).toLowerCase();
        if(enc==='binary'||enc==='latin1'||enc==='ascii')return Array.from(value,v=>String.fromCharCode(v)).join('');
        return sdk.bytes.decode(Array.from(value,v=>v.toString(16).padStart(2,'0')).join(''),enc==='utf-8'?'utf8':enc);
      }
      slice(start,end){return Bytes.from(Uint8Array.prototype.slice.call(this,start,end));}
    }
    const bytes=v=>Bytes.from(v), hex=v=>bytes(v).toString('hex');
    const checkLength=(value,limit=1048576)=>{if(typeof value==='string'&&value.length>limit)throw Error('Input too long');return value;};
    // These small codecs are part of LX's published JS contract, including its
    // UTF-16-unit encoder and permissive three-byte decoder. Keep Buffer (the
    // extra compatibility global) and the V2 native SDK standards compliant.
    const lxStringToBytes=text=>{
      const out=[];
      for(let i=0;i<text.length;i++){
        const c=text.charCodeAt(i);
        if(c<128)out.push(c);
        else if(c<2048)out.push((c>>6)|192,(c&63)|128);
        else out.push((c>>12)|224,((c>>6)&63)|128,(c&63)|128);
      }
      return new Bytes(out);
    };
    const lxBytesToString=input=>{
      const data=Array.from(input),out=[];
      for(let i=0;i<data.length;){
        const b=data[i];
        if(b<128){out.push(String.fromCharCode(b));i++;}
        else if(b>=192&&b<224){out.push(String.fromCharCode(((b&31)<<6)|(data[i+1]&63)));i+=2;}
        else{out.push(String.fromCharCode(((b&15)<<12)|((data[i+1]&63)<<6)|(data[i+2]&63)));i+=3;}
      }
      return out.join('');
    };
    // Java String.getBytes(UTF_8) replaces isolated UTF-16 surrogates with '?'.
    const javaText=text=>text.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]|[\uD800-\uDFFF]/g,value=>value.length===2?value:'?');
    const lxBuffer={
      from(input,encoding){
        if(typeof input==='string'){
          if(encoding==='binary')throw Error('Binary encoding is not supported for input strings');
          if(encoding==='base64'){
            checkLength(input);
            // Android's standard decoder skips nonalphabet bytes and ignores
            // unused pad bits. Canonicalize that contract for native decoding.
            let clean=input.replace(/[^A-Za-z0-9+/=]/g,'');
            const padding=clean.indexOf('='),alphabet='ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
            if(padding>=0){
              if(!/^={1,2}$/.test(clean.slice(padding))||clean.length%4!==0)throw Error('Invalid base64');
              const count=clean.length-padding;
              if((count===2&&padding%4!==2)||(count===1&&padding%4!==3))throw Error('Invalid base64');
              clean=clean.slice(0,padding);
            }
            const remainder=clean.length%4;
            if(remainder===1)throw Error('Invalid base64');
            if(remainder===2||remainder===3)clean=clean.slice(0,-1)+alphabet[alphabet.indexOf(clean[clean.length-1])&(remainder===2?48:60)];
            return Bytes.from(clean+'='.repeat((4-clean.length%4)%4),'base64');
          }
          if(encoding==='hex')return new Bytes(input.match(/.{1,2}/g).map(value=>parseInt(value,16)));
          return lxStringToBytes(input);
        }
        if(Array.isArray(input))return new Bytes(input);
        throw Error('Unsupported input type');
      },
      bufToString(input,format){
        if(!Array.isArray(input)&&!ArrayBuffer.isView(input))throw Error('Input is not a valid buffer');
        if(format==='binary')return input;
        if(format==='hex')return new Bytes(input).toString('hex');
        const text=lxBytesToString(input);
        if(format==='base64')return Bytes.from(javaText(checkLength(text))).toString('base64');
        return text;
      }
    };
    const lxDataBytes=value=>{
      if(typeof value==='string')return Bytes.from(javaText(checkLength(value)));
      if(Array.isArray(value)||ArrayBuffer.isView(value))return Bytes.from(lxBuffer.bufToString(value,'base64'),'base64');
      throw Error('data type error: '+typeof value);
    };
    function rsaEncrypt(value,pem){
      const der=Bytes.from(pem.replace(/-----[^-]+-----/g,'').replace(/\s/g,''),'base64');
      function tlv(start){const tag=der[start++];let length=der[start++];if(length&128){const count=length&127;length=0;if(count>4)throw Error('Invalid RSA key');for(let i=0;i<count;i++)length=length*256+der[start++];}if(!Number.isFinite(length)||start+length>der.length)throw Error('Invalid RSA key');return {tag,start,end:start+length};}
      // Mobile imports an X509EncodedKeySpec, so bare PKCS#1 keys and other
      // algorithm identifiers must fail instead of being treated as RSA keys.
      const outer=tlv(0),algorithm=tlv(outer.start),oid=tlv(algorithm.start);
      if(outer.tag!==48||outer.end!==der.length||algorithm.tag!==48||oid.tag!==6||der.slice(oid.start,oid.end).toString('hex')!=='2a864886f70d010101')throw Error('Invalid RSA key');
      const bit=tlv(algorithm.end),seq=tlv(bit.start+1);
      if(bit.tag!==3||der[bit.start]!==0||bit.end!==outer.end||seq.tag!==48||seq.end!==bit.end)throw Error('Invalid RSA key');
      const n=tlv(seq.start);
      if(n.tag!==2)throw Error('Invalid RSA modulus');
      const e=tlv(n.end),modulusHex=der.slice(n.start,n.end).toString('hex').replace(/^00/,''),size=modulusHex.length/2,input=bytes(value);
      if(e.tag!==2||e.end!==seq.end||!modulusHex||der[n.start]&128||der[e.start]&128)throw Error('Invalid RSA key');
      if(input.length>size)throw Error('RSA input too large');
      const modulus=BigInt('0x'+modulusHex);let exponent=BigInt('0x'+der.slice(e.start,e.end).toString('hex')),base=input.length?BigInt('0x'+input.toString('hex')):0n,out=1n;
      if(base>=modulus)throw Error('RSA input exceeds modulus');
      while(exponent>0n){if(exponent&1n)out=out*base%modulus;base=base*base%modulus;exponent>>=1n;}
      return Bytes.from(out.toString(16).padStart(size*2,'0'),'hex');
    }
    const api={version:'2.0.0',env:'desktop',currentScriptInfo:Object.freeze({...info,rawScript:original}),
      EVENT_NAMES:Object.freeze({request:'request',inited:'inited',updateAlert:'updateAlert'}),
      async on(event,fn){
        if(!['request','inited','updateAlert'].includes(event)||event!=='request')throw Error('The event is not supported: '+event);
        handler=fn;
      },
      async send(event,data){
        if(!['request','inited','updateAlert'].includes(event))throw Error('The event is not supported: '+event);
        if(event==='request')throw Error('Unknown event name: '+event);
        if(event==='updateAlert'){
          if(updateAlertSent)throw Error('The update alert can only be called once.');
          updateAlertSent=true;
          if(!data||typeof data!=='object')throw Error('parameter format error.');
          if(!data.log||typeof data.log!=='string')throw Error('log is required.');
          const log=data.log.length>1024?data.log.substring(0,1024)+'...':data.log;
          const url=data.updateUrl&&/^https?:\/\/[^\s$.?#].[^\s]*$/.test(data.updateUrl)&&data.updateUrl.length<=1024?data.updateUrl:undefined;
          // Desktop has no LX update modal. Forward the validated notice as a
          // diagnostic without claiming an alert was displayed or opening URLs.
          print('info',['LX update notice',info.name||'',log,...(url?[url]:[])]);
          return;
        }
        if(initialized)throw Error('Script is inited');
        initialized=true;
        try {
        if(!data)throw Error('Missing required parameter init info');
        if(!data.sources||typeof data.sources!=='object'||Array.isArray(data.sources))throw Error('LX plugin sources are invalid');
        const allowed={kw:['128k','320k','flac','hires','atmos','atmos_plus','master'],kg:['128k','320k','flac','hires','atmos','master'],tx:['128k','320k','flac','hires','atmos','atmos_plus','master'],wy:['128k','320k','flac','hires','atmos','master'],mg:['128k','320k','flac','hires'],git:['128k','320k','flac'],local:[]};
        for(const source of Object.keys(allowed)){
          const d=data.sources[source];
          if(!d||typeof d!=='object'||Array.isArray(d)||d.type!=='music')continue;
          if(!Array.isArray(d.actions)||!Array.isArray(d.qualitys))throw Error('LX source actions and qualitys must be arrays');
          if(!d.actions.includes('musicUrl'))continue;
          const q=d.qualitys;
          if(Array.isArray(q))sources[source]={qualities:allowed[source].filter(value=>q.includes(value))};
        }
        if(!Object.keys(sources).length)throw Error('LX has no musicUrl sources');
        resolveReady();
        } catch(error) {
          // Mobile send('inited') resolves after reporting invalid init data to
          // its native loader; the application-facing ready promise rejects.
          rejectReady(error);
        }
      },
      request(url,options,callback){
        if(typeof url!=='string'||typeof callback!=='function')throw Error('Invalid LX request');
        options=options&&typeof options==='object'?options:{};
        checkLength(JSON.stringify({requestKey:Math.random().toString(),url,options:{method:options.method||'get',timeout:typeof options.timeout==='number'&&options.timeout>0?Math.min(60000,options.timeout):undefined,headers:options.headers,body:options.body,form:options.form,formData:options.formData,binary:options.binary===true}}),2097152);
        const headers={};for(const [key,value] of Object.entries(options.headers||{})){if(!['string','number','boolean'].includes(typeof value))throw Error('Invalid LX header');headers[key]=String(value);}
        const hasHeader=name=>Object.keys(headers).some(k=>k.toLowerCase()===name);
        if(!hasHeader('accept'))headers.Accept='application/json';
        if(!hasHeader('user-agent'))headers['User-Agent']=desktopUserAgent;
        let body,bodyHex;
        const contentType=value=>{if(!Object.keys(headers).some(k=>k.toLowerCase()==='content-type'))headers['Content-Type']=value;};
        const isPost=String(options.method===undefined?'get':options.method).toLowerCase()==='post';
        if(isPost&&options.form&&!hasHeader('content-type')){body=Object.entries(options.form).map(([k,v])=>encodeURIComponent(k)+'='+encodeURIComponent(String(v))).join('&');contentType('application/x-www-form-urlencoded');}
        else if(options.formData){
          const boundary='----baka'+sdk.crypto.randomBytes(12);body=Object.entries(options.formData).map(([k,v])=>{if(/[\r\n\"]/.test(k))throw Error('Invalid multipart field');return '--'+boundary+'\r\nContent-Disposition: form-data; name="'+k+'"\r\n\r\n'+String(v)+'\r\n';}).join('')+'--'+boundary+'--\r\n';contentType('multipart/form-data; boundary='+boundary);
        }else{
          if(isPost)contentType('application/json');
          const type=Object.entries(headers).find(([key])=>key.toLowerCase()==='content-type');
          if(options.body!=null){
            if(options.body instanceof ArrayBuffer||ArrayBuffer.isView(options.body))bodyHex=hex(options.body);
            else if(type&&type[1]==='application/json'&&options.body)body=JSON.stringify(options.body);
            else body=String(options.body);
          }
        }
        const operation={active:true};pending.add(operation);
        const transport=sdk.http.start({url,method:typeof options.method==='string'?options.method:'GET',headers,body,bodyHex,responseType:'bytes',timeoutMs:typeof options.timeout==='number'&&options.timeout>0?Math.trunc(Math.min(60000,options.timeout)):13000});
        transport.promise.then(response=>{
          if(!operation.active)return;
          const raw=Bytes.from(response.body,'hex');let result=options.binary===true?{type:'Buffer',data:Array.from(raw)}:raw.toString('utf8');
          if(options.binary!==true){try{result=JSON.parse(result);}catch(_){}}
          callback(null,{statusCode:response.status,statusMessage:response.statusMessage||'',headers:response.headers,body:result},result);
        },error=>{if(operation.active)callback(error,null,null);}).catch(error=>sdk.log.error('LX callback failed',String(error))).finally(()=>{operation.active=false;pending.delete(operation);});
        return ()=>{if(!operation.active||operation.aborted)return;operation.aborted=true;transport.abort();};
      },
      utils:{buffer:lxBuffer,crypto:{
        rsaEncrypt:(v,key)=>{if(typeof key!=='string')throw Error('Invalid RSA key');key=key.replace('-----BEGIN PUBLIC KEY-----','').replace('-----END PUBLIC KEY-----','');checkLength(key);const data=lxDataBytes(v);checkLength(data.toString('base64'));try{return rsaEncrypt(data,key);}catch(_){return new Bytes(0);}},
        md5:v=>{if(typeof v!=='string')throw Error('param required a string');checkLength(encodeURIComponent(v));return sdk.crypto.hash('md5',hex(v));},
        randomBytes:n=>{const result=new Bytes(n);for(let i=0;i<n;i++)result[i]=Math.floor(Math.random()*256);return result;},
        aesEncrypt:(v,mode,key,iv)=>{
          if(!['aes-128-cbc','aes-128-ecb'].includes(mode))throw Error('Binary encoding is not supported for input strings');
          const data=lxDataBytes(v),keyBytes=lxDataBytes(key);
          checkLength(data.toString('base64'));checkLength(keyBytes.toString('base64'));
          let ivHex='';
          if(mode==='aes-128-cbc'){
            const input=lxDataBytes(iv);checkLength(input.toString('base64'));
            const padded=input.length?Bytes.alloc(16):Bytes.from(sdk.crypto.randomBytes(16),'hex');
            if(input.length)padded.set(input.subarray(0,16));ivHex=padded.toString('hex');
          }
          try{return Bytes.from(sdk.crypto.aesEncrypt({mode:mode.endsWith('cbc')?'cbc':'ecb',keyHex:keyBytes.toString('hex'),ivHex,dataHex:data.toString('hex'),padding:'pkcs7'}),'hex');}catch(_){return new Bytes(0);}
        }
      },zlib:{inflate:async v=>Bytes.from(sdk.bytes.decompress(hex(v)),'hex'),deflate:async v=>Bytes.from(sdk.bytes.compress(hex(v)),'hex')}}
    };
    // Obfuscated LX scripts use indirect eval and Function constructors to find
    // their global object. A lexical facade alone cannot preserve those lookups.
    const freeze=value=>{if(value&&typeof value==='object'){for(const item of Object.values(value))freeze(item);Object.freeze(value);}return value;};
    const facade=globalThis;Object.defineProperty(facade,'lx',{value:freeze(api),enumerable:true});
    for(const key of ['globalThis','global','window','self'])Object.defineProperty(facade,key,{value:facade});
    const module={exports:{}};
    Object.assign(facade,{module,exports:module.exports,require:()=>{throw Error('LX scripts cannot import npm modules');},Buffer:Bytes,console:consoleApi,setTimeout:delay,clearTimeout:cancel,setInterval:interval,clearInterval});
    Object.defineProperty(facade,'env',{value:sdk.settings,enumerable:true});
    let startupError;
    try{evaluate.call(facade);}catch(error){startupError=error;rejectReady(error);}
    // LX allows a 60s request timeout. Do not reject inited while an awaited
    // startup request is still legitimately waiting for its error callback.
    // The shared V2 timer primitive caps each individual wait at 60s.
    let timeout=nativeSetTimeout(()=>{timeout=nativeSetTimeout(()=>rejectReady(Error('LX initialization timed out before inited')),5000);},60000);
    const initializedPromise=ready.then(()=>{nativeClearTimeout(timeout);if(startupError)throw startupError;if(typeof handler!=='function')throw Error('LX request handler missing');},error=>{nativeClearTimeout(timeout);throw error;});
    return {ready:initializedPromise,sources,call:request=>handler.call(api,request)};
  }
  return async function resolve(request,sdk){
    session=session||initialize(sdk);await session.ready;
    if(request.__bakaLxInitialize===true)return {sources:session.sources};
    const context=request.context;
    if(!context||context.protocol!=='lx'||typeof context.source!=='string'||!context.musicInfo||typeof context.musicInfo!=='object')throw Error('LX resolver requires provider-prepared context');
    const source=context.source==='qq'?'tx':context.source,quality=request.quality||context.quality;
    if(!session.sources[source]||(source!=='local'&&!session.sources[source].qualities.includes(quality))){const e=Error('LX source or quality unsupported');e.code='quality_unavailable';throw e;}
    const result=await session.call({source,action:'musicUrl',info:{type:quality,musicInfo:context.musicInfo}});
    const payload=typeof result==='string'?{url:result}:result;
    const value=payload&&payload.data&&typeof payload.data.url==='string'?payload.data:payload;
    if(!value||typeof value.url!=='string'||value.url.length>2048)throw Error('LX returned invalid media URL');
    const url=new URL(value.url);if(!['http:','https:'].includes(url.protocol)||!url.hostname)throw Error('LX returned invalid media URL');
    const ekey=[value,payload,value.extra,payload.extra].map(v=>v&&(v.ekey||v.eKey)).find(v=>typeof v==='string'&&v.length>=32);
    const format=[value,payload].map(v=>v&&v.format).find(v=>typeof v==='string'&&v);
    const qualityValue=typeof value.quality==='string'?value.quality:typeof value.type==='string'?value.type:undefined;
    const normalized={...value,url:url.href,...(ekey?{ekey}:{}),...(format?{format}:{}),...(qualityValue?{extra:{...value.extra,quality:qualityValue}}:{})};
    if(JSON.stringify({source,action:'musicUrl',data:{type:quality,url:url.href,ekey,format,extra:qualityValue?{quality:qualityValue}:undefined}}).length>2097152)throw Error('Input too long');
    return normalized;
  };
}
