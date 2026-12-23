// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// CSSOM rounds used dimensions to decimal strings. Restore the
// layout-unit value before reparsing, rather than losing a unit per text block.
const round=Math.round,parse=Number.parseFloat,finite=Number.isFinite
const slice=Function.prototype.call.bind(String.prototype.slice) as (value:string,start:number,end:number)=>string
const isPxToken=Function.prototype.call.bind(RegExp.prototype.test,/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?px$/i) as (value:string)=>boolean
export function resolvedBoxDimension(value:string):string {
  if(!isPxToken(value))return value
  const pixels=parse(value),units=pixels*64
  return finite(units)?`${round(units)/64}px`:value
}
export function resolvedGridTracks(value:string):string {
  let result='',start=0
  for(let i=0;i<=value.length;i++)if(i===value.length||value[i]===' ') {
    result+=resolvedBoxDimension(slice(value,start,i))
    if(i<value.length)result+=' '
    start=i+1
  }
  return result
}
