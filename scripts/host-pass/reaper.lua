-- The host pass in REAPER (FRAMEWORK.md F-DAW): run as a ReaScript at
-- startup (`reaper -nosplash -new -cfgfile INI reaper.lua`), it plays one
-- plugin's case through the seven steps of compat/README.md and appends
-- each step's outcome, as it ends, to the job's steps file:
--
--   STEP<TAB>pass|fail<TAB>MS<TAB>MESSAGE
--
-- so a host that crashes mid-step leaves every step before it recorded.
-- scripts/host-pass.py writes the job (job.lua, beside this file's
-- caller: a Lua table) and reads the steps, the bounce and REAPER's log.
-- Each step runs in its own deferred call so REAPER's UI (and the
-- plugin's editor) gets its event loop between them.

local job = dofile(os.getenv("HOST_PASS_JOB") or error("HOST_PASS_JOB names the job"))

local version = assert(io.open(job.version_file, "w"))
version:write((reaper.GetAppVersion():gsub("/.*", "")), "\n")
version:close()

local out = assert(io.open(job.steps, "a"))
local function record(step, ok, ms, message)
  message = tostring(message or ""):gsub("[\t\r\n]+", " ")
  out:write(step, "\t", ok and "pass" or "fail", "\t", math.floor(ms + 0.5), "\t", message, "\n")
  out:flush()
end

local function quit()
  out:close()
  -- Quitting with a changed project asks to save it: open an empty one
  -- instead, without asking, then quit.
  local empty = job.dir .. "/empty.rpp"
  local f = assert(io.open(empty, "w"))
  f:write("<REAPER_PROJECT 0.1\n>\n")
  f:close()
  reaper.Main_openProject("noprompt:" .. empty)
  reaper.Main_OnCommand(40004, 0) -- File: Quit REAPER
end

local track, fx, param

-- The FX the pass plays is the track's only one.
local function find_fx()
  track = reaper.GetTrack(0, 0)
  fx = track and reaper.TrackFX_GetCount(track) == 1 and 0 or -1
  return fx >= 0
end

local function param_values()
  local values = {}
  for i = 0, reaper.TrackFX_GetNumParams(track, fx) - 1 do
    values[#values + 1] = reaper.TrackFX_GetParamNormalized(track, fx, i)
  end
  return values
end

-- Each step returns ok, message; an error() inside one is a failure.
local steps = {}

-- REAPER lists a plugin as "CLAP: Name (Vendor)" ("CLAPi:", "VST3:",
-- "VST3i:" …); the case names the plugin as it reports itself.
local fx_name
steps[#steps + 1] = { "scan", function()
  local i, seen = 0, {}
  local want = job.prefix .. "i?: " .. job.plugin:gsub("%p", "%%%0") .. " %("
  while true do
    local ok, name = reaper.EnumInstalledFX(i)
    if not ok then break end
    if name:find("^" .. want) then fx_name = name end
    if name:find(job.plugin, 1, true) then seen[#seen + 1] = name end
    i = i + 1
  end
  if fx_name then return true, fx_name end
  return false, ("no %s plugin named %s among %d installed FX (similar: %s)"):format(
    job.prefix, job.plugin, i, #seen > 0 and table.concat(seen, ", ") or "none")
end }

steps[#steps + 1] = { "instantiate", function()
  reaper.GetSetProjectInfo(0, "PROJECT_SRATE", job.sample_rate, true)
  reaper.GetSetProjectInfo(0, "PROJECT_SRATE_USE", 1, true)
  reaper.InsertTrackAtIndex(0, false)
  track = reaper.GetTrack(0, 0)
  reaper.SetOnlyTrackSelected(track)
  reaper.SetEditCurPos(0, false, false)
  if job.stimulus then
    if reaper.InsertMedia(job.stimulus, 0) ~= 1 then return false, "could not insert " .. job.stimulus end
  else
    local item = reaper.CreateNewMIDIItemInProj(track, 0, job.seconds, false)
    local take = reaper.GetActiveTake(item)
    for _, n in ipairs(job.notes) do
      local on = reaper.MIDI_GetPPQPosFromProjTime(take, n.on_s)
      local off = reaper.MIDI_GetPPQPosFromProjTime(take, n.off_s)
      reaper.MIDI_InsertNote(take, false, false, on, off, 0, n.key, n.velocity, true)
    end
    reaper.MIDI_Sort(take)
  end
  fx = reaper.TrackFX_AddByName(track, fx_name, false, -1)
  if fx < 0 then return false, "TrackFX_AddByName found no " .. fx_name end
  local _, name = reaper.TrackFX_GetFXName(track, fx)
  return true, name
end }

steps[#steps + 1] = { "editor", function()
  reaper.TrackFX_Show(track, fx, 3) -- a floating window
  if not reaper.TrackFX_GetFloatingWindow(track, fx) then return false, "no editor window opened" end
  return true, "opened", function()
    reaper.TrackFX_Show(track, fx, 2)
    if reaper.TrackFX_GetFloatingWindow(track, fx) then return false, "the editor window stayed open" end
    return true, "opened and closed"
  end
end }

steps[#steps + 1] = { "automate", function()
  for i = 0, reaper.TrackFX_GetNumParams(track, fx) - 1 do
    local _, name = reaper.TrackFX_GetParamName(track, fx, i)
    if name == job.param then param = i break end
  end
  if not param then return false, "no param named " .. job.param end
  local env = reaper.GetFXEnvelope(track, fx, param, true)
  if not env then return false, "no envelope for " .. job.param end
  reaper.DeleteEnvelopePointRange(env, -1, job.seconds + job.tail_seconds + 1)
  for _, p in ipairs(job.points) do
    -- shape 1: square, the value held until the next point
    reaper.InsertEnvelopePoint(env, p[1] / job.sample_rate, p[2], 1, 0, false, true)
  end
  reaper.Envelope_SortPoints(env)
  local n = reaper.CountEnvelopePoints(env)
  if n ~= #job.points then return false, ("%d points written, %d read back"):format(#job.points, n) end
  for i, p in ipairs(job.points) do
    local _, t, v = reaper.GetEnvelopePoint(env, i - 1)
    if math.abs(t * job.sample_rate - p[1]) > 0.01 or math.abs(v - p[2]) > 1e-9 then
      return false, ("point %d reads back %.9f at %.6f s"):format(i - 1, v, t)
    end
  end
  return true, ("%s (param %d): %d points"):format(job.param, param, n)
end }

steps[#steps + 1] = { "state", function()
  local before = param_values()
  local path = job.dir .. "/project.rpp"
  reaper.Main_SaveProjectEx(0, path, 0)
  reaper.Main_openProject("noprompt:" .. path)
  if not find_fx() then return false, "the reopened project has no " .. fx_name end
  local after = param_values()
  if #after ~= #before then return false, ("%d params saved, %d reopened"):format(#before, #after) end
  for i = 1, #before do
    if math.abs(after[i] - before[i]) > 1e-6 then
      local _, name = reaper.TrackFX_GetParamName(track, fx, i - 1)
      return false, ("%s: %.6f saved, %.6f reopened"):format(name, before[i], after[i])
    end
  end
  local env = reaper.GetFXEnvelope(track, fx, param, false)
  local n = env and reaper.CountEnvelopePoints(env) or 0
  if n ~= #job.points then return false, ("the envelope reopened with %d points of %d"):format(n, #job.points) end
  return true, ("%d params and %d envelope points round-trip"):format(#after, n)
end }

steps[#steps + 1] = { "bounce", function()
  local P = function(k, v) reaper.GetSetProjectInfo(0, k, v, true) end
  local S = function(k, v) reaper.GetSetProjectInfo_String(0, k, v, true) end
  S("RENDER_FILE", job.dir)
  S("RENDER_PATTERN", "bounce")
  S("RENDER_FORMAT", job.render_format)
  P("RENDER_SETTINGS", 0)   -- the master mix
  P("RENDER_BOUNDSFLAG", 0) -- a custom range
  P("RENDER_STARTPOS", 0)
  P("RENDER_ENDPOS", job.seconds + job.tail_seconds)
  P("RENDER_SRATE", job.sample_rate)
  P("RENDER_CHANNELS", job.channels)
  P("RENDER_TAILFLAG", 0)
  P("RENDER_ADDTOPROJ", 0)
  P("RENDER_DITHER", 0)
  P("RENDER_NORMALIZE", 0)
  local file = job.dir .. "/bounce.wav"
  os.remove(file) -- REAPER asks before overwriting one
  reaper.Main_OnCommand(42230, 0) -- bounce with the settings above, closing its dialog
  local f = io.open(file, "rb")
  if not f then return false, "no bounce.wav written" end
  local size = f:seek("end")
  f:close()
  return true, ("bounce.wav, %d bytes"):format(size)
end }

steps[#steps + 1] = { "unload", function()
  if not reaper.TrackFX_Delete(track, fx) then return false, "TrackFX_Delete refused" end
  local n = reaper.TrackFX_GetCount(track)
  if n ~= 0 then return false, n .. " FX left on the track" end
  return true, ""
end }

local function run(i, step, started)
  if i > #steps then return quit() end
  local name, body = steps[i][1], step or steps[i][2]
  started = started or reaper.time_precise()
  local ok, good, message, after = pcall(body)
  if not ok then good, message = false, good end
  if good and after then
    -- the step's second half, after REAPER has run its UI for a moment
    local due = reaper.time_precise() + (job.ui_wait or 0.5)
    local function wait()
      if reaper.time_precise() < due then return reaper.defer(wait) end
      run(i, after, started)
    end
    return reaper.defer(wait)
  end
  record(name, good, (reaper.time_precise() - started) * 1000, message)
  if not good then return quit() end
  reaper.defer(function() run(i + 1) end)
end

reaper.defer(function() run(1) end)
