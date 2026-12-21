# Location on Linux

Open **Settings → Location** or Control Center. Both switches start off.

- **Location** enables requests on this machine. Turning it off stops tracking and clears the track.
- **Allow agents to use location** applies to all of the owner's agents and Assistants together. Turning it off stops agent sampling and denies further agent reads. The person retains the track. Turning access back on gives agents access to that track again.

The location pin is visible during a fix or run. Settings shows who started the request, the effective interval and a Stop button. Stop keeps the track available until a new run, device Location off or kernel restart. One run fits in memory, up to 86,400 points.

The controls and pin stay available if the receiver disconnects during a run. Stop works even when the kernel cannot read the settings file. Switching access off takes effect immediately in memory. If saving fails, Settings reports the failure. After repairing storage, choose **Keep agent access off** or **Keep Location off** in Settings. This saves both switches without turning either on. Until the save succeeds, the previous saved permissions may return on restart. If the file cannot be read at startup, both permissions start off.

## Ask an Assistant

“Track my run every five seconds. Tell me when GPS gets a fix. Use the summary for distance and pace. Keep coordinates private.”

| Room command | Result |
| --- | --- |
| `location status` | Switches, activity, actor and any service issue. This is the only data in the shared status feed. |
| `location current` | A fresh point with signed decimal degrees, source, UTC time in Unix milliseconds and accuracy in metres when known. |
| `location start 5` | Start collecting every five seconds. Choose a whole number from 1 to 3,600. Check status for acquisition failures. |
| `location summary` | First fix wait and accuracy, elapsed time, point count, distance in metres and average seconds per kilometre. No coordinates. |
| `location track 0` | The summary and up to 100 points from a zero-based offset. Continue with `next_offset` when present. |
| `location stop` | Stop the active request. Read the summary or track afterwards. |

Start returns before the first fix. The clock starts with the request, so pace includes time waiting for GPS. Distance sums the great-circle segments between successive fixes. Position noise can add distance while standing still. During a run, current uses the last sample only if it is within 15 seconds of the machine clock.

Use summary for progress checks. Asking for points can send them to the agent's provider. The service does not upload routes, reverse-geocode positions or use an IP lookup. The local Device protocol represents latitude and longitude as signed integers in ten-millionths of a degree. The Room command converts them to decimal degrees.

## Sources and power

The kernel uses ModemManager on the system bus. The kernel user needs permission to configure and read the modem's location interface. An existing public location broadcast prevents private GPS use. The service asks for NMEA or raw GPS, preserves other enabled sources and restores the previous refresh rate at the end. On supported modems it requests XTRA assistance over HTTPS from configured servers without submitting coordinates. Failure to load assistance leaves standalone GPS available.

GGA horizontal dilution multiplied by five gives a rough accuracy estimate in metres. The result marks this as estimated. Raw fixes without uncertainty report unknown accuracy. On machines without GNSS, the service can read GeoClue's local static source at `/etc/geolocation`. A static fix describes a configured place and cannot measure a run.

UPower low-battery warnings or a charge of 15% or less increase the minimum sampling interval to 15 seconds. For intervals of a minute or more the kernel releases its GPS sources between samples. Time to reacquire can extend the interval.
