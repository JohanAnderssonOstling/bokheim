"""Field mechanics shared by the HTTP, stored-state, metadata, and record generators."""

SCALARS = {
    'u64': ('u64', 'uint64', 'Varint(u64::MAX)'),
    'u32': ('u32', 'uint32', 'Varint(u32::MAX as u64)'),
    'u16': ('u32', 'uint32', 'Varint(u16::MAX as u64)'),
    'usize': ('u64', 'uint64', 'Varint(usize::MAX as u64)'),
    'i32': ('i32', 'sint32', 'Varint(u32::MAX as u64)'),
    'i64': ('i64', 'int64', 'Varint(u64::MAX)'),
    'bool': ('bool', 'bool', 'Varint(1)'),
    'f32': ('f32', 'float', 'Fixed32'),
}

def base(t):
    return t.removeprefix('box:').lstrip('?*').split(':')[0]

def enum_value(name, variants, expression):
    return 'match '+expression+' { '+', '.join(f'{name}::{variant} => {i}' for variant,i in variants.items())+' }'

def write_field(tag, t, expression, write_value, explicit=False):
    if t.startswith('*'):
        return f'for item in {expression}.iter() {{ '+write_value(tag,base(t),'item',True)+' }'
    if t.startswith('?'):
        return f'if let Some(item) = {expression}.as_ref() {{ '+write_value(tag,base(t),'item',True)+' }'
    return write_value(tag,base(t),expression+'.as_ref()' if t.startswith('box:') else expression,explicit)

def decode_field(t, expression, decode, message):
    b=base(t)
    if t.startswith('*'):return expression+'.into_iter().map(|item| Ok('+decode(b,'item')+')).collect::<Result<_, WireError>>()?'
    if t.startswith('?'):return expression+'.map(|item| Ok('+decode(b,'item')+')).transpose()?'
    if t.startswith('box:'):return 'Box::new('+decode(b,'*required('+expression+')?')+')'
    return decode(b,'required('+expression+')?' if message else expression)

def message(name, fields, primitives, enums, proto_type, visibility='pub'):
    out=['#[derive(Clone, PartialEq, Message)]',f'{visibility} struct {name}Proto {{']
    schema=[]
    for tag,field,t in fields:
        b=base(t); repeated=t.startswith('*'); optional=t.startswith('?'); boxed=t.startswith('box:')
        rust,wire,kind=primitives[b] if b in primitives else ('i32','int32',f'Varint({max(enums[b].values())})') if b in enums else (proto_type(b),'message',f'Message(<{proto_type(b)} as Schema>::fields)')
        label='repeated' if repeated else 'optional' if optional or wire=='message' else ''
        if boxed:rust='Box<'+rust+'>'
        rust=f'Vec<{rust}>' if repeated else f'Option<{rust}>' if label=='optional' else rust
        attributes=(', '+label if label else '')+(', boxed' if boxed else '')
        out.extend([f'    #[prost({wire}{attributes}, tag="{tag}")]',f'    pub {field}: {rust},'])
        count=t.split(':')[-1] if repeated else '1'
        schema.append(f'Field {{ tag: {tag}, kind: Kind::{kind}, count: {count} }}')
    return out+['}',f'impl Schema for {name}Proto {{ fn fields() -> &\'static [Field] {{ &[ '+', '.join(schema)+' ] } }']


def decode_scalar(t, expression, primitives, enums):
    if t in enums:
        return 'match '+expression+' { '+', '.join(f'{number} => {t}::{variant}' for variant,number in enums[t].items())+f', _ => return Err(invalid("unknown {t}")) }}'
    if t in ('u16','usize'):
        return t+'::try_from('+expression+').map_err(invalid)?'
    return expression if t in primitives else None

def value_writer(primitives, enums, byte_values, custom=None, scalar_values=None, emit_defaults=False):
    custom=custom or {}
    scalar_values=scalar_values or {}
    def write(tag,t,expression,explicit=False):
        explicit=explicit or emit_defaults
        arg=expression[1:-1] if expression.startswith('(') and expression.endswith(')') else expression
        if t in custom:return custom[t](tag,arg)
        if t in byte_values:
            value=byte_values[t](expression)
            code=f'encoder.bytes({tag}, {value})?;'
            return code if explicit else f'if !{value}.is_empty() {{ {code} }}'
        if t not in primitives and t not in enums:
            return f'encoder.message({tag}, |encoder| {expression}.encode_fields(encoder))?;'
        if t=='f32':
            code=f'encoder.float({tag}, *{expression})?;'
            return code if explicit else f'if *{expression} != 0.0 {{ {code} }}'
        if t in scalar_values:value=scalar_values[t](expression)
        elif t in enums:value=enum_value(t,enums[t],arg)
        elif t=='i32':value=f'(((*{expression} as u32) << 1) ^ ((*{expression} >> 31) as u32)) as u64'
        else:value=f'*{expression} as u64'
        code=f'encoder.varint({tag}, scalar)?;'
        return f'{{ let scalar = {value}; '+(code if explicit else f'if scalar != 0 {{ {code} }}')+' }'
    return write

def proto_message(name, fields, primitives, enums):
    lines=[f'message {name} {{']
    for tag,field,t in fields:
        b=base(t)
        wire=primitives[b][1] if b in primitives else 'int32' if b in enums else b
        label='repeated ' if t.startswith('*') else 'optional ' if t.startswith('?') else ''
        if b in enums:lines.append('  // '+', '.join(f'{number} = {variant}' for variant,number in enums[b].items()))
        if t.startswith('*'):lines.append(f'  // Maximum entries: {t.split(":")[1]}.')
        lines.append(f'  {label}{wire} {field} = {tag};')
    return lines+['}', '']

# Contents entries and saved positions carry the same address contract.
BOOK_LOCATION_VARIANTS = {
    'Document': (1, [(1, 'inner', 'str')]),
    'Epub': (2, [(1, 'inner', 'EpubCfi')]),
    'Page': (3, [(1, 'inner', 'u32')]),
    'Audiobook': (4, [(1, 'inner', 'u64')]),
}
EPUB_CFI_FIELDS = [(1, 'value', 'str'), (2, 'scope', 'EpubCfiScope')]
EPUB_CFI_SCOPES = {'Document': 0, 'Publication': 1}

def union(name, cases, primitives, enums, decode, write, visibility='pub', codec=False):
    """Generate a native protobuf oneof and its domain conversion in either codec style."""
    out=[]; proto=[]
    for variant, (_, fields) in cases.items():
        out+=message(name+variant, fields, primitives, enums, lambda t:t+'Proto', visibility)
        proto+=proto_message(name+variant, fields, primitives, enums)
    tags=', '.join(str(tag) for tag, _ in cases.values())
    out+=['#[derive(Clone, PartialEq, Message)]', f'{visibility} struct {name}Proto {{', f'#[prost(oneof="{name}Kind", tags="{tags}")]', f'pub kind: Option<{name}Kind>,', '}', f'impl Schema for {name}Proto {{']
    if name=='LibraryStateEntry':out+=['const MAX_FIELDS: usize = 524_288;', 'const MAX_DEPTH: usize = 96;']
    out+=['fn fields() -> &\'static [Field] { &[ '+', '.join(f'Field {{ tag: {tag}, kind: Kind::Oneof({name}{v}Proto::fields), count: 1 }}' for v,(tag,_) in cases.items())+' ] }', '}', '#[derive(Clone, PartialEq, prost::Oneof)]', f'{visibility} enum {name}Kind {{']
    for v,(tag,_) in cases.items():out+=[f'#[prost(message, tag="{tag}")]', f'{v}(Box<{name}{v}Proto>),']
    out+=['}']
    if codec:out+=[f'impl Codec for {name} {{', f'type Proto = {name}Proto;', "fn encode_fields(&self, encoder: &mut Encoder<'_>) -> Result<(), WireError> { match self {"]
    else:out+=[f"fn encode_{name}(value: &{name}, encoder: &mut Encoder<'_>) -> Result<(), WireError> {{ match value {{"]
    domain='Self' if codec else name
    for v,(tag,fields) in cases.items():
        pattern=f'{domain}::{v}'+('(inner)' if fields and fields[0][1]=='inner' else ' { '+', '.join(f for _,f,_ in fields)+' }' if fields else '')
        out+=[pattern+f' => encoder.message({tag}, |'+('encoder' if fields else '_')+'| { '+' '.join(write_field(i,t,f,write) for i,f,t in fields)+' Ok(()) }),']
    out+=['} }']
    opening='let location = match' if name=='BookLocation' else 'Ok(match'
    out+=[f'fn from_proto(value: Self::Proto) -> Result<Self, WireError> {{ {opening} required(value.kind)? {{'] if codec else [f'fn decode_{name}(value: {name}Proto) -> Result<{name}, WireError> {{ {opening} required(value.kind)? {{']
    for v,(_,fields) in cases.items():
        values=[decode_field(t,'value.'+f,decode,base(t) not in primitives and base(t) not in enums) for _,f,t in fields]
        construct=f'{domain}::{v}'+('('+values[0]+')' if fields and fields[0][1]=='inner' else ' { '+', '.join(f+': '+value for (_,f,_),value in zip(fields,values))+' }' if fields else '')
        out+=[f'{name}Kind::{v}('+('value' if fields else '_')+') => '+construct+',']
    out+=['}; location.validate().map_err(invalid)?; Ok(location) }' if name=='BookLocation' else '}) }']+(['}'] if codec else [])
    proto += [f'message {name} {{', '  oneof kind {']+[f'    {name}{v} '+''.join('_'+c.lower() if c.isupper() else c for c in v).lstrip('_')+f' = {tag};' for v,(tag,_) in cases.items()]+['  }','}','']
    return out,proto
