// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import {readRoomBrowserPresentation} from "./room-browser-presentation.js"
import type { RoomBrowserRegion } from "./room-display-types.js"
import type { RoomEnvironmentSnapshot } from "./room-environment-requests.js"
const binding={session_id:"room",environment_id:"environment"}
const region={tab_id:"tab",generation:5,document_id:"browser-doc",viewport_width:1280,viewport_height:800} as RoomBrowserRegion
const environment={...binding,runtime_generation:7,viewport:{revision:0,desktop_pixel_width:1600,desktop_pixel_height:1200},tabs:[{tab_id:"tab",document_revision:9}]} as unknown as RoomEnvironmentSnapshot
const measured={environment_id:"environment",runtime_generation:7,viewport_revision:0,document_revision:9,browser_generation:5,document_id:"browser-doc",content_rect:{x:40,y:160,width:1280,height:800},css_width:1280,css_height:800}
const response=(display_binding:unknown)=>({RoomEnvironmentTabAccessibility:{accessibility:{session_id:"room",tab_id:"tab",document_revision:9,display_binding}}})
test("measured content origin keeps browser and Room identities distinct and accepts revision zero",()=>{assert.deepEqual(readRoomBrowserPresentation(response(measured),binding,region,environment),measured)})
test("missing, stale or foreign measurement never manufactures an offset",()=>{
  for(const value of [undefined,{...measured,environment_id:"foreign"},{...measured,runtime_generation:8},{...measured,viewport_revision:1},{...measured,document_revision:8},{...measured,browser_generation:7},{...measured,document_id:"other"},{...measured,css_width:1279},{...measured,content_rect:{x:500,y:0,width:1280,height:800}}])assert.throws(()=>readRoomBrowserPresentation(response(value),binding,region,environment),/binding|bounds/)
})
