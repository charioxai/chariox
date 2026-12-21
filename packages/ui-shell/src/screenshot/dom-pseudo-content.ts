// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// CSSOM string content is paint; counters and resources need their own renderer.
const codePoint=String.fromCodePoint,hex=Number.parseInt
export function pseudoContentText(value:string):string|null {
  if(value[0]!== '"')return null
  let text=''
  for(let i=1;i<value.length;i++) {
    const c=value[i]!
    if(c==='"')return i===value.length-1?text:null
    if(c!=='\\'){text+=c;continue}
    if(++i===value.length)return null
    const escaped=value[i]!
    if(escaped==='\n'||escaped==='\r'||escaped==='\f') {
      if(escaped==='\r'&&value[i+1]==='\n')i++
      continue
    }
    let digits=''
    for(let j=0;j<6&&i<value.length;j++,i++) {
      const digit=value[i]!
      if(!(digit>='0'&&digit<='9'||digit>='a'&&digit<='f'||digit>='A'&&digit<='F'))break
      digits+=digit
    }
    if(!digits){text+=escaped;continue}
    const point=hex(digits,16)
    text+=codePoint(point===0||point>0x10ffff||point>=0xd800&&point<=0xdfff?0xfffd:point)
    if(value[i]==='\r'&&value[i+1]==='\n')i++
    else if(value[i]!==' '&&value[i]!=='\t'&&value[i]!=='\n'&&value[i]!=='\r'&&value[i]!=='\f')i--
  }
  return null
}
