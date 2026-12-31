// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Unit and regression tests for post-model digit/time formatting across English,
//! Spanish, Finnish, and mixed Spanish-English utterances.
use super::digits::format_spoken_digits;
use super::spoken_text;

const PROSE_MUST_STAY_WORDS: &[(&str, &str)] = &[
    ("en", "One of them left early before the meeting finished."),
    ("en", "Let me think for a second before we answer."),
    ("en", "She is the first person to test this build."),
    ("en", "I have two short replies to send tonight."),
    ("en", "That was once in a lifetime, honestly."),
    ("en", "Nobody wanted to be the third wheel at dinner."),
    ("es", "Uno de ellos salió antes de terminar la reunión."),
    ("es", "Espera un segundo que reviso el mensaje."),
    ("es", "Ella fue la primera persona en probar esta versión."),
    ("es", "Tengo un mensaje corto y dos preguntas rápidas."),
    ("es", "Había una vez un pueblo pequeño cerca del mar."),
    ("es", "Me dio cien vueltas al asunto antes de decidir."),
    ("fi", "Yksi heistä lähti aikaisin ennen kokouksen loppua."),
    ("fi", "Odota hetki, luen ensin tämän yhden viestin."),
    ("fi", "Hän on ensimmäinen henkilö, joka kokeili tätä."),
    ("fi", "Minulla on kaksi lyhyttä kysymystä huomisesta."),
    ("fi", "Tämä on ainoa kerta kun näin sen tapahtuvan."),
    ("fi", "Toinen vaihtoehto tuntuu paljon paremmalta nyt."),
    (
        "es-en",
        "One of them dijo que el deploy está listo para hoy.",
    ),
    (
        "es-en",
        "Solo queda un pequeño fix y two short tests antes de cerrar.",
    ),
];

const CORPUS_REFS: &[(&str, &str, &str)] = &[
    ("en_short_q", "en", "Where is Maren Lind right now?"),
    ("en_med_nums", "en", "Open Calendar and ToDo, then send an email in Mail to Miguel at 14:30 about the 42.50 invoice on GitHub."),
    ("en_pause", "en", "Check the Browser tab for Chariox. Then tell Maren the release is ready."),
    ("en_noisy", "en", "Open Calendar and ToDo, then send an email in Mail to Miguel at 14:30 about the 42.50 invoice on GitHub."),
    ("en_far1m", "en", "Open Calendar and ToDo, then send an email in Mail to Miguel at 14:30 about the 42.50 invoice on GitHub."),
    ("en_long60", "en", "Good morning Miguel, here is the full plan for Wednesday December 30 at 09:30 in Madrid. First, open Mail and check whether Maren Lind sent the updated contract for 1,250 euros. Second, open Calendar and move the Helsinki sync from 11:00 to 15:45 so everyone has time to review the slides. Did the Browser tests pass on version 0.1.4? If any test failed, write a short note in ToDo and open Terminal to inspect the logs before the demo starts. Remember to test Messages with two short replies and verify that local dictation handles English, Spanish, and Finnish cleanly without sending recordings to any remote server. Finally, check GitHub for open pull requests from the team, confirm that every license is compatible, and wrap up the checklist before 18:00 tonight."),
    ("es_short_q", "es", "¿A qué hora empieza la reunión mañana?"),
    ("es_med_nums", "es", "Abre Mail y Calendar, y avisa a Miguel y a Maren Lind antes de las 14:30 sobre el presupuesto de 425 euros en Chariox."),
    ("es_pause", "es", "Busca el último mensaje en Messages. Y guarda una nota en ToDo para el viernes."),
    ("es_noisy", "es", "Abre Mail y Calendar, y avisa a Miguel y a Maren Lind antes de las 14:30 sobre el presupuesto de 425 euros en Chariox."),
    ("es_far1m", "es", "Abre Mail y Calendar, y avisa a Miguel y a Maren Lind antes de las 14:30 sobre el presupuesto de 425 euros en Chariox."),
    ("es_long60", "es", "Buenos días Miguel, este es el resumen completo para hoy miércoles 30 de diciembre a las 09:30 en Madrid. Primero abre Mail y comprueba si Maren Lind ha enviado la factura de 1250 euros con todos los datos correctos. Después entra en Calendar y mueve la llamada con Helsinki de las 11:00 a las 15:45 para revisar la presentación con calma. ¿Funcionan todas las pruebas del navegador Browser en la versión 0.1.4? Si ves algún fallo, apunta una tarea nueva en ToDo y revisa el registro en Terminal antes de empezar la demostración. También conviene comprobar Messages con un mensaje corto y confirmar que el dictado local reconoce inglés, español y finés sin enviar nada fuera del dispositivo. Por último revisa GitHub para ver si queda algún cambio pendiente y cierra la lista antes de las 18:00."),
    ("fi_short_q", "fi", "Moneltako kokous alkaa huomenna?"),
    ("fi_med_nums", "fi", "Avaa Mail ja Calendar, ja lähetä viesti Maren Lindille kello 14:30 laskusta 425 euroa Chariox-sovelluksessa."),
    ("fi_pause", "fi", "Tarkista Helsinki ja Espoo säätiedot. Lisää muistutus ToDo-listalle kello yhdeksän."),
    ("fi_noisy", "fi", "Avaa Mail ja Calendar, ja lähetä viesti Maren Lindille kello 14:30 laskusta 425 euroa Chariox-sovelluksessa."),
    ("fi_far1m", "fi", "Avaa Mail ja Calendar, ja lähetä viesti Maren Lindille kello 14:30 laskusta 425 euroa Chariox-sovelluksessa."),
    ("fi_long60", "fi", "Hyvää huomenta Miguel, tässä on keskiviikon 30. joulukuuta ohjelma kello 09:30 alkaen Helsingissä. Avaa ensin Mail ja tarkista, lähettikö Maren Lind päivitetyn sopimuksen summalle 1250 euroa. Siirrä sen jälkeen Calendar-sovelluksessa Madridin tapaaminen kello 11:00 ajasta kello 15:45 aikaan. Menivätkö kaikki Browser-testit läpi versiossa 0.1.4? Jos jokin testi epäonnistui, kirjoita muistiinpano ToDo-listalle ja katso lokit Terminal-ikkunasta ennen esitystä. Tarkista myös Messages-sovellus lyhyellä testiviestillä ja varmista, että paikallinen sanelu ymmärtää englantia, espanjaa ja suomea lähettämättä ääntä ulkopuoliselle palvelulle. Katso lopuksi GitHubista avoimet pyynnöt ja viimeistele tarkistuslista ennen kello 18:00 tänään."),
    ("cs_short_pr", "es-en", "Abre el pull request y haz merge."),
    ("cs_short_q", "es-en", "¿Puedes revisar el deploy de Chariox en GitHub antes de las 14:30?"),
    ("cs_med_nums", "es-en", "Envía un email a Maren Lind en Mail y actualiza el sprint review en ToDo y Calendar con el bug fix 3142."),
    ("cs_pause", "es-en", "Corre el test suite en Terminal. Si pasa green haz squash merge en main."),
    ("cs_noisy", "es-en", "Envía un email a Maren Lind en Mail y actualiza el sprint review en ToDo y Calendar con el bug fix 3142."),
    ("cs_far1m", "es-en", "¿Puedes revisar el deploy de Chariox en GitHub antes de las 14:30?"),
];

const CORPUS_144_TRANSCRIPTS: &[(&str, usize, &str)] = &[
    ("whisper-base-q5_1", 0, "Where is Marin Lind right now?"),
    ("whisper-base-q5_1", 1, "Open Calendar and to do, then send an email in Mail to Miguel at 1430 about the 42.50 invoice on GitHub."),
    ("whisper-base-q5_1", 2, "Check the browser tab for Chariots. Then tell Maran the release is ready."),
    ("whisper-base-q5_1", 3, "Open calendar and to do, then send an email and mail to Miguel at 1430 about the 42.50 invoice on Get Home."),
    ("whisper-base-q5_1", 4, "Open Calendar and to do, then send an email in mail to Miguel at 1430 about the 42.50 invoice on GitHub."),
    ("whisper-base-q5_1", 5, "Good morning Miguel. Here is the full plan for Wednesday, December 30 at 9.30 in Madrid. First, open mail and check whether Marin Lin sent the updated contract for 1,250 euros. Second, open calendar and move the Helsinki Sink from 11.00 to 15.45 so everyone has time to review the slides. Did the browser tests pass on version 0.1.4? If any test failed, write a short note in to do and open terminal to inspect the logs before the demo starts. Remember to test messages with two short replies and verify that local dictation handles English, Spanish, and finish cleanly without sending recordings to any remote server. Finally, check GitHub for open pull requests from the team, confirm that every license is compatible and wrap up the checklist before 18.00 tonight."),
    ("whisper-base-q5_1", 6, "¿A qué hora empieza la reunión mañana?"),
    ("whisper-base-q5_1", 7, "Abre Maillic Alendard y Abisa Amiel y Amaren Limz antes de las 1430 sobre el presupuesto de 425 euros en Chaereox."),
    ("whisper-base-q5_1", 8, "busca el último mensaje en mesajes y guarda una nota en todo para el viernes"),
    ("whisper-base-q5_1", 9, "abre Maílic Alendab y Abisa Miel y Amaren Lim antes de las 1430 sobre el de supuesto de 425 euros en chariones"),
    ("whisper-base-q5_1", 10, "Abre, Maílica Lendar y Abisa Miel y Amaren Limz antes de las 1430 sobre el presupuesto de 425 euros en Chaereox."),
    ("whisper-base-q5_1", 11, "Buenos días Miguel, este es el resumen completo para hoy miércoles 30 de diciembre a las 9 30 en Madrid. Primero abre, Miley comproba si mare en linza ha enviado la factura de 1.250 euros con todos los datos correctos. Después entra en calendar y mueve la llamada con el SINKE de las 1100 a las 1545 para revisar la presentación con cama. Funcionan todas las pruebas del navegador brosa de la versión 0.1.4. Si ves a un fallo apunta a una tarea nueva en todo y revisas el registro en terminal antes de empezar la demostración. También conviene comprobar mensajes con un mensaje corto y confirmar que el dictado local reconoce inglés, español y financiar sin enviar nada fuera del dispositivo. Por último revisar HitWoop para ver si queda algún cambio pendiente y cierra la lista antes de las 1800."),
    ("whisper-base-q5_1", 12, "Moneltakokokuus alkaa huomenda."),
    ("whisper-base-q5_1", 13, "Avaa Maail ja Kalendar ja lähetäviästi Marin Lindille Kello 4.13.425 Euroa-Farjoksovelluksessa."),
    ("whisper-base-q5_1", 14, "Tarjasta Helsinki ja ESPO-säätierut. Lisaan muistutusto roolistalle kello yhdeksen."),
    ("whisper-base-q5_1", 15, "Avaa, May ja Kalendat. Lähetä viesin Marin Lindileksjellot 4.30.4.25 Euroa Harjoksovelluksessa."),
    ("whisper-base-q5_1", 16, "Avaa main ja kalendaa ja lähetäviesti Marin Lindille kelloot 4,3,425 Euroa-harjoksovelluksessa."),
    ("whisper-base-q5_1", 17, "Hyvää huomenta Mikuel, tässä on keskiviikon 30 joulukuuta ohjelma 1130 alkaen Helsinniissä. Avaa ensin maailja tarkista, lähettiko Marin Lindt tai vitetyn sopimuksen summalle tuot 250 euroa. Siirrasen jälkeen kalennasovelluksessa maailt riinin tapaaminen kello 11.00 ajasta kello 15.45 aikaan. Menivätkö kaikki prohuisertesi läpi versiossa nollapiste yksi piste neljä? Jos jokin testi epäonnistui, kirjoita muistiin panotoorolistalle ja katsoilokit terminalikkunasta ennen esitystä. Tarkista myös messakesovelluslyhyellä testiviestillä ja varmista, että paikallinen sanelu ymmärtää enuantia, espanjaa ja suomean lähettämättä ääntä ulkopuoliselle palvelulle. Katso-lopuksi, kiit hubista avoimet, pynet ja viimeistelle tarkistuslista ennen kello 12.00 tänään."),
    ("whisper-base-q5_1", 18, "Αύρελ πούνιδε κέστια φμαρχε."),
    ("whisper-base-q5_1", 19, "Puedes revisar el Deproidet Serio Exce en hitubantes de las 14-30?"),
    ("whisper-base-q5_1", 20, "Envía un email a Maire, Linse en Nail y actualiza el sprint reviego en todo y calendar con el bufix 3.142."),
    ("whisper-base-q5_1", 21, "Corre el test suite interminal. Si pasadrenas, cuás neje en man."),
    ("whisper-base-q5_1", 22, "envía un email a Maiden Linton Mail y a cualita el screen te reía o en todo y calendar con el bufix 3.100 cuente"),
    ("whisper-base-q5_1", 23, "puedes realizar el de Blue and the Cherry Exx en hitu antes de las 14.30."),
    ("whisper-small-q8_0", 0, "Where is Marin Lind right now?"),
    ("whisper-small-q8_0", 1, "Open calendar and to do, then send an email and mail to Miguel at 14.30 about the 42.50 invoice on GitHub."),
    ("whisper-small-q8_0", 2, "Check the browser tab for choreos. Then tell Meron the release is ready."),
    ("whisper-small-q8_0", 3, "Open calendar and to do, then send an email and mail to Miguel at 1430 about the 42.50 invoice on GitHub."),
    ("whisper-small-q8_0", 4, "Open calendar and to do. Then send an email in mail to Miguel at 1430 about the 42.50 invoice on GitHub."),
    ("whisper-small-q8_0", 5, "Good morning Miguel, here is the full plan for Wednesday, December 30 at 9.30 in Madrid. First, open mail and check whether Marin Lin sent the updated contract for 1,250 euros. Second, open calendar and move the Helsinki sync from 11.00 to 15.45 so everyone has time to review the slides. Did the browser tests pass on version 0.1.4? If any test failed, write a short note in to-do and open terminal to inspect the logs before the demo starts. Remember to test messages with two short replies and verify that local dictation handles English, Spanish, and finish cleanly without sending recordings to any remote server. Finally, check it hub for open pull requests from the team, confirm that every license is compatible, and wrap up the checklist before 18.00 tonight."),
    ("whisper-small-q8_0", 6, "¿A qué hora empieza la reunión mañana?"),
    ("whisper-small-q8_0", 7, "Abre Miley Calendar y avisa a Miel y a Maren Lindt antes de las 14.30 sobre el presupuesto de 425 euros en Chariotx."),
    ("whisper-small-q8_0", 8, "busca el último mensaje en mensajes y guarda una nota en todo para el viernes."),
    ("whisper-small-q8_0", 9, "abre Miley Calendar y avisa a Miel y a Maren Lind antes de las 14.30 sobre el presupuesto de 425 euros en Chaviones."),
    ("whisper-small-q8_0", 10, "Abre Miley Calendar y avisa a Miel y a Maren Lindt antes de las 14.30 sobre el presupuesto de 425 euros en Chariotx."),
    ("whisper-small-q8_0", 11, "Buenos días, Miguel. Este es el resumen completo para hoy, miércoles 30 de diciembre a las 9.30 en Madrid. Primero abre My League con pruebas y Maren Linza ha enviado la factura de 1.250 euros con todos los datos correctos. Después entra en calendad y mueve la llamada con el SYNC y de las 11.00 a las 15.45 para revisar la presentación con cama. Funcionan todas las pruebas del navegador browser en la versión 0.1.4. Si ves algún fallo, apunta una tarea nueva en todo y revisa el registro en terminal antes de empezar la demostración. También conviene comprobar mensajes con un mensaje corto y confirmar que el dictado local reconoce inglés, español y finés sin enviar nada fuera del dispositivo. Por último, revisa a HitWop para ver si queda algún cambio pendiente y cierra la lista antes de las 18.00."),
    ("whisper-small-q8_0", 12, "Moneltakokokuus alkaa huomenna."),
    ("whisper-small-q8_0", 13, "Avaa mail ja kalendar. Lähetä viesti Marren Lindtille kello 14.30 laskusta 425 euroa harjoksovelluksessa."),
    ("whisper-small-q8_0", 14, "Tarkista Helsinki ja Espoo säätierot. Lisää muistutuston rolistalle kello 9."),
    ("whisper-small-q8_0", 15, "Aavaa mail ja kalentäri. Lähetä viesti Marren Lindtille kiellot 14-30 lastusta 425 euroa harjoksovelluksessa."),
    ("whisper-small-q8_0", 16, "Aavaa mail ja kalendar. Lähetäviesti Marren Lindille kelloit 14.30 laskusta 425 euroa harjoitsovelluksessa."),
    ("whisper-small-q8_0", 17, "Hyvää huomenta Mikael, tässä on keskiviikon 30 joulukuuta ohjelma kello 9.30 alkaen Helsingissä. Aavaa ensin mailja tarkista, lähettikö Maren Lindt päivitetyn sopimuksen summaille 1250 euroa. Siirra sen jälkeen kalennasovelluksessa Madridin tapaaminen kello 11.00 ajasta kello 15.45 aikaan. Menivätkö kaikki provusertesit läpi versiossa 0.1.4? Jos jokin testi epäonnistui, kirjoita muistiin panottoon rollistalle ja katso loki terminalikkunasta ennen esitystä. Tarkista myös Messakessovellus lyhyellä testiviestillä ja varmista, että paikallinen sanelu ymmärtää Englantia, Espanjaa ja Suomea lähettämättä ääntä ulkopuoliselle palvelulle. Katso lopuksi, kit-hupista avoimet, pyynnät ja viimeistelle tarkistuslista ennen kello 18.00 tänään."),
    ("whisper-small-q8_0", 18, "Abre el puñe de que esti ya esmerge."),
    ("whisper-small-q8_0", 19, "¿Puedes revisar el de Play de Chariot Zenjitsu antes de las 14.30?"),
    ("whisper-small-q8_0", 20, "Envíe a un email a Mare, Lincen Mail y actualiza el sprint, revíe o en todo y calendar con el Bufix 3142."),
    ("whisper-small-q8_0", 21, "Corre el test suite en terminal. Si pasa, grae nazkwas merge en main."),
    ("whisper-small-q8_0", 22, "Envíe a un email a Mare linton mail y a cualita el screen revíeo en todo y calendar con el Buffyx 3.140"),
    ("whisper-small-q8_0", 23, "puedes revisar el de Play de Chariotx en G2 antes de las 14.30."),
    ("whisper-large-v3-turbo-q5_0", 0, "Where is Marin Lind right now?"),
    ("whisper-large-v3-turbo-q5_0", 1, "Open Calendar and Todo, then send an email and mail to Miguel at 1430 about the 42.50 invoice on GitHub."),
    ("whisper-large-v3-turbo-q5_0", 2, "Check the browser tab for Chariots. Then tell Marin the release is ready."),
    ("whisper-large-v3-turbo-q5_0", 3, "Open Calendar and Todo, then send an email and mail to Miguel at 14:30 about the 42.50 invoice on GitHub."),
    ("whisper-large-v3-turbo-q5_0", 4, "Open Calendar and Todo, then send an email and mail to Miguel at 14:30 about the 42.50 invoice on GitHub."),
    ("whisper-large-v3-turbo-q5_0", 5, "Good morning Miguel. Here is the full plan for Wednesday, December 30 at 9.30 in Madrid. First, open mail and check whether Marin Lin sent the updated contract for 1,250 euros. Second, open calendar and move the Helsinki sink from 11.00 to 15.45 so everyone has time to review the slides. Did the browser tests pass on version 0.1.4? If any test failed, write a short note in To-Do and open Terminal to inspect the logs before the demo starts. Remember to test messages with too short replies and verify that local dictation handles English, Spanish, and Finnish cleanly without sending recordings to any remote server. Finally, check GitHub for open pull requests from the team, confirm that every license is compatible, and wrap up the checklist before 18.00 tonight."),
    ("whisper-large-v3-turbo-q5_0", 6, "¿A qué hora empieza la reunión mañana?"),
    ("whisper-large-v3-turbo-q5_0", 7, "Abre Miley Calendar y avisa a Miguel y a Maren Linz antes de las 14.30 sobre el presupuesto de 425 euros en Chariox."),
    ("whisper-large-v3-turbo-q5_0", 8, "Busca el último mensaje en mensajes. Y guarda una nota en todo para el viernes."),
    ("whisper-large-v3-turbo-q5_0", 9, "Abre Miley Calendar y avisa a Miel y a Maren Lin antes de las 14.30 sobre el presupuesto de 425 euros en Chariotas."),
    ("whisper-large-v3-turbo-q5_0", 10, "Abre Miley Calendar y avisa a Miel y a Maren Linz antes de las 14.30 sobre el presupuesto de 425 euros en Chariox."),
    ("whisper-large-v3-turbo-q5_0", 11, "Buenos días Miguel, este es el resumen completo para hoy miércoles 30 de diciembre a las 9.30 en Madrid. Primero abre Miley y comprueba si Maren Linz ha enviado la factura de 1.250 euros con todos los datos correctos. Después entra en Calendar y mueve la llamada con el Sinki de las 11.00 a las 15.45 para revisar la presentación con cama. ¿Funcionan todas las pruebas del navegador browser en la versión 0.1.4? Si ves algún fallo, apunta una tarea nueva en todo y revisa el registro en terminal antes de empezar la demostración. También conviene comprobar mensajes con un mensaje corto y confirmar que el dictado local reconoce inglés, español y finés sin enviar nada fuera del dispositivo. Por último, revisa GitHub para ver si queda algún cambio pendiente y cierra la lista antes de las 18.00."),
    ("whisper-large-v3-turbo-q5_0", 12, "Moneltako kokous alkaa huomenna?"),
    ("whisper-large-v3-turbo-q5_0", 13, "Avaa mail ja kalender ja lähetä viesti Maren Lindille kello 14.30 laskusta 425 euroa Harjoks-sovelluksessa."),
    ("whisper-large-v3-turbo-q5_0", 14, "Tarkista Helsinkiä, Espoo säätiedot. Lisää muistutustorro listalle kello 9."),
    ("whisper-large-v3-turbo-q5_0", 15, "Avaa mail ja kalendat ja lähetä viesti Maren Lindille kello 14.30 lastusta 425 euroa Harjox-sovelluksessa."),
    ("whisper-large-v3-turbo-q5_0", 16, "Avaa mail ja kalendan ja lähetä viesti Maren Lindille kello 14.30 laskusta 425 euroa Harjoks-sovelluksessa."),
    ("whisper-large-v3-turbo-q5_0", 17, "Hyvää huomenta Mikuel, tässä on keskiviikon 30. joulukuuta ohjelma kello 9.30 alkaen Helsingissä. Aavaa ensin mailja tarkista, lähettikö Maren Lind päivitetyn sopimuksen summalle 1250 euroa. Siirrä sen jälkeen kalennasovelluksessa Madriinin tapaaminen kello 11.00 ajasta kello 15.45 aikaan. Menivätkö kaikki browser-testit läpi versiossa 0.1.4? Jos jokin testi epäonnistui, kirjoita muistiinpanotorolistalle ja katso logit terminaalikkunasta ennen esitystä. Tarkista myös messakesovellus lyhyellä testiviestillä ja varmista, että paikallinen sanelu ymmärtää englantia, espanjaa ja suomea lähettämättä ääntä ulkopuoliselle palvelulle. Katso lopuksi GitHubista avoimet pyynnöt ja viimeistele tarkistuslista ennen kello 18.00 tänään."),
    ("whisper-large-v3-turbo-q5_0", 18, "Abre el puño de Kesti y haz mergen."),
    ("whisper-large-v3-turbo-q5_0", 19, "¿Puedes revisar el deploy de Chariox en GitHub antes de las 14.30?"),
    ("whisper-large-v3-turbo-q5_0", 20, "Envía un email a Mare, link email y actualiza el sprint, review en todo y calendar con el Bufix 3142."),
    ("whisper-large-v3-turbo-q5_0", 21, "Corre el test suite en terminal. Si pasa green, haz squash merge en main."),
    ("whisper-large-v3-turbo-q5_0", 22, "Envía un email a Maren Lintenmail y actualiza el screen, review en todo y calendar con el Wufix 3140."),
    ("whisper-large-v3-turbo-q5_0", 23, "Puedes revisar el deploy de Chariox en Gitu antes de las 14.30."),
    ("parakeet-tdt-0.6b-v3-int8", 0, "Where is Marin Lind right now?"),
    ("parakeet-tdt-0.6b-v3-int8", 1, "Open calendar and to do, then send an email and mail to Miguel at 1430 about the forty two point five zero invoice on GitHub."),
    ("parakeet-tdt-0.6b-v3-int8", 2, "Check the browser tab for Chariot. Then tell Marin the release is ready."),
    ("parakeet-tdt-0.6b-v3-int8", 3, "Open calendar and to do, then send an email and mail to Miguel at 1430 about the 42.50 invoice on GitHub."),
    ("parakeet-tdt-0.6b-v3-int8", 4, "Open calendar and to do, then send an email and mail to Miguel at fourteen thirty about the forty two point five zero invoice on GitHub."),
    ("parakeet-tdt-0.6b-v3-int8", 5, "Good morning Miguel. Here is the full plan for Wednesday, December 30, 9.30 in Madrid. First, open mail and check whether Marin Lynn sent the updated contract for €1250. Second, open calendar and move the Helsinki sync from 1100 to 1545 so everyone has time to review the slides. Did the browser tests pass on version 0.1.4? If any test failed, write a short note in to do and open terminal to inspect the logs before the demo starts. Remember to test messages with two short replies and verify that local dictation handles English, Spanish, and finish cleanly without sending recordies to any remote server. Finally, check GitHub for open pull requests from the team, confirm that every license is compatible, and wrap up the checklist before 1800 tonight."),
    ("parakeet-tdt-0.6b-v3-int8", 6, "¿A qué hora empieza la reunión mañana?"),
    ("parakeet-tdt-0.6b-v3-int8", 7, "Abre Maile Calendar y avisa a Miel y a Maren Lindz antes de las 14.30 sobre el presupuesto de cuatrocientos veinticinco euros en Charriox."),
    ("parakeet-tdt-0.6b-v3-int8", 8, "Busca el último mensaje en mensajes. Y guarda una nota en todo para el viernes."),
    ("parakeet-tdt-0.6b-v3-int8", 9, "Abre Miley Calendar y avisa a Migu y a Maren Lynn antes de las 14.30 sobre el presupuesto de 425 euros en Chaniotes."),
    ("parakeet-tdt-0.6b-v3-int8", 10, "Abre Miley calendar y avisa a Miel y a Maren Lynn antes de las catorce treinta sobre el presupuesto de cuatrocientos veinticinco euros en Chariox."),
    ("parakeet-tdt-0.6b-v3-int8", 11, "Buenos días Miguel, este es el resumen completo para hoy miércoles 30 de diciembre a las 9.30 en Madrid. Primero abre Mile y comprueba si Maren Linz ha enviado la factura de 1250 euros con todos los datos correctos. Después entra en calendar y mueve la llamada con el SINCI de las 11.00 a las 15.45 para revisar la presentación con calma. ¿Funcionan todas las pruebas del navegador Browser en la versión 0.1.4? Si ves algún fallo, apunta una tarea nueva en todo y revisa el registro en terminal antes de empezar la demostración. También conviene comprobar mensajes con un mensaje corto y confirmar que el dictado local reconoce inglés, español y finés sin enviar nada fuera del dispositivo. Por último, revisa Hitbook para ver si queda algún cambio pendiente y cierra la lista antes de las 18.00."),
    ("parakeet-tdt-0.6b-v3-int8", 12, "Moneltako kokous alkaa huomenna?"),
    ("parakeet-tdt-0.6b-v3-int8", 13, "Avaa Main ja Kalender. Lähetä viesti Marren lindille kello 14.30 laskusta 425 euroa Harjoks sovelluksessa."),
    ("parakeet-tdt-0.6b-v3-int8", 14, "Tarkista Helsinkiä Espoo sääiedot. Lisää muistutus roistalle kello 9."),
    ("parakeet-tdt-0.6b-v3-int8", 15, "Avaa Maile ja Kalendari. Lähetä viesti Maren lintille kello 1430 laskusta 425 euroa harjoksovelluksessa."),
    ("parakeet-tdt-0.6b-v3-int8", 16, "Avaa Main ja Kalender. Lähetä viesti Marren lintille kello 1430 laskusta 425 euroa Karjoks-sovelluksessa."),
    ("parakeet-tdt-0.6b-v3-int8", 17, "Hyvää huomenta Mikel. Tässä on keskiviikon 30. ohjelma kello 9.30 alkaen Helsingissä avaa ensin mailia tarkista, lähettikö Maren Lint päivitetyn sopimuksen summalle 1250 euroa. Siirra sen jälkeen kalendasovelluksessa Madridin tapaaminen kello 11.00 ajasta kello 1545 aikaan. Menivätkö kaikki proosertestit läpi versiossa 0.1.4. Jos jokin testi epäonnistui kirjoita muistiinpanotoro listalle ja katso loki terminaalikunasta ennen esitystä. Tarkista myös Messakesovellus lyhyellä testiviestillä ja varmista, että paikallinen sanelu ymmärtää Englantia Espanjaan ja Suomea lähettämtä ääntä ulkopuoliselle palvelulle. Katso lopuksi GitHubista avoimet pynnet ja viimeistelle tarkistuslista ennen kello 18.00 tänään."),
    ("parakeet-tdt-0.6b-v3-int8", 18, "Abre el puño de Kasti y hazmerje."),
    ("parakeet-tdt-0.6b-v3-int8", 19, "¿Puedes revisar el deploy de Cherio Ex en Hitube antes de las catorce treinta?"),
    ("parakeet-tdt-0.6b-v3-int8", 20, "Envía un email a Mare, Linz en Mail y actualiza el sprint review en todo y calendar con el Bufix 3142."),
    ("parakeet-tdt-0.6b-v3-int8", 21, "Corre el test suite en terminal. Si pasa Grenad Squash merge en Mine."),
    ("parakeet-tdt-0.6b-v3-int8", 22, "Envía un email a Mare, LinkedIn Mail y actualiza el sprint review en todo y calendar con el Bufix 3140."),
    ("parakeet-tdt-0.6b-v3-int8", 23, "¿puedes revisar el deploy de Chariox en Hitub antes de las catorce treinta?"),
    ("canary-1b-v2-int8", 0, "Where is Marin Lind right now?"),
    ("canary-1b-v2-int8", 1, "Open Calendar and To Do, then send an email and mail to Miguel at 14:30 about the 42.50 invoice on GitHub."),
    ("canary-1b-v2-int8", 2, "Check the browser tab for Chariots. Then tell Marin the release is ready."),
    ("canary-1b-v2-int8", 3, "Open Calendar and To Do. Then send an email and mail to Miguel at 14:30 about the 42.50 bill on GitHub."),
    ("canary-1b-v2-int8", 4, "Open Calendar and Todo. Then send an email and mail to Miguel at 14:30 about the 42.50 invoice on GitHub."),
    ("canary-1b-v2-int8", 5, "Good morning Miguel. Here is the full plan for Wednesday, december thirtieth at nine thirty in Madrid. First, open mail and check whether Marin Lynn sent the updated contract for one thousand two hundred fifty euros. Second, open calendar, and move the Helsinki sink from eleven zero zero to fifteen forty five so everyone has time to review the slides. Did the browser tests pass on version zero point one point four? If any test failed, write a short note in Todo and open terminal to inspect the logs before the demo starts. Remember to test messages with two short replies and verify that local dictation handles English, Spanish, and finish cleanly without sending recordies to any remote server. Finally, check GitHub for open poll requests from the team, confirm that every license is compatible, and wrap up the checklist before eighteen zero zero tonight."),
    ("canary-1b-v2-int8", 6, "¿A qué hora empieza la reunión mañana?"),
    ("canary-1b-v2-int8", 7, "Abre Miley Calendar y avisa a Miel y a Maren Lindz antes de las 14:30 sobre el presupuesto de 425 euros en Chariox."),
    ("canary-1b-v2-int8", 8, "Busca el último mensaje en mensajes y guarda una nota en todo para el viernes."),
    ("canary-1b-v2-int8", 9, "Abre Miley Calendar y avisa a Miel y a Maren Lynn antes de las 14:30 sobre el presupuesto de 425 euros en cañones."),
    ("canary-1b-v2-int8", 10, "Abre Miley Calendar y avisa a Miguel y a Maren Lind antes de las 14.30 sobre el presupuesto de 425 euros en Chariox."),
    ("canary-1b-v2-int8", 11, "Buenos días Miguel, este es el resumen completo para hoy miércoles 30 de diciembre a las 9.30 en Madrid. Primero abre Miley con pruebas y Maren Linz ha enviado la factura de 1.250 euros con todos los datos correctos. Después entra en calendario y mueve la llamada con el Synky de las 11.00 a las 15.45 para revisar la presentación con calma. ¿Funcionan todas las pruebas del navegador crosser en la versión 0.1.4? Si ves algún fallo, apunta una tarea nueva en todo y revisa el registro en terminal antes de empezar la demostración. También conviene comprobar mensajes con un mensaje corto y confirmar que el dictado local reconoce inglés, español y fines sin enviar nada fuera del dispositivo. Por último, revisa Hitbook para ver si queda algún cambio pendiente y cierra la lista antes de las 18.0."),
    ("canary-1b-v2-int8", 12, "Moneltako kokous alkaa huomenna?"),
    ("canary-1b-v2-int8", 13, "Avaa Mail ja kalendar ja lähetä viesti Maren Lindille kello 14.30 laskusta 425 euroa harjoituksessa."),
    ("canary-1b-v2-int8", 14, "Tarkista Helsinkiä, estua säätierot. Lisää muistutusta roolistalle kello yhdeksän."),
    ("canary-1b-v2-int8", 15, "Avaa Mail ja kalenteri ja lähetä viesti Maren Lindille kello 14.30 laskuista 425 euroa harjoituksessa."),
    ("canary-1b-v2-int8", 16, "Avaa Maail ja kalenteri ja lähetä viesti Maren Lindille kello 14.30 laskuista 425 euroa harjoituksessa."),
    ("canary-1b-v2-int8", 17, "Hyvää huomenta Mikuel, tässä on keskiviikon 30. joulukuuta ohjelma kello 9.30 alkaen Helsingissä. Avaa ensin Mail ja tarkista, lähettikö Maren Lind päivitetyn sopimuksen summalle 1250 euroa. Siirrä sen jälkeen kalendasovelluksessa Madriniin tapaaminen kello 11.00 ajasta kello 15.45 aikaan. Menivätkö kaikki provosertestit läpi versiossa 0.1.4? Jos jokin testi epäonnistui, kirjoita muistiinpano Torro listalle ja katso logit terminaalikkunasta ennen esitystä. Katso lopuksi KitHubista avoimet pyynnöt ja viimeistele tarkistuslista ennen kello 18.00 tänään."),
    ("canary-1b-v2-int8", 18, "Abre el puño de Kesty y Azmerge."),
    ("canary-1b-v2-int8", 19, "¿Puedes revisar el deploy de CharioX en G-Tube antes de las 14.30?"),
    ("canary-1b-v2-int8", 20, "Envía un email a Mare, Lindsay Mail y actualiza el sprint, reviego en todo y calendar con el Buffix 3142."),
    ("canary-1b-v2-int8", 21, "Corre el test suite en terminal. Si pasa Grenad Squas Merge en Main."),
    ("canary-1b-v2-int8", 22, "Envíe un email a Marel, Linton Mail y acuelita el sprint, reliego en todo y calendar con el Bufix 3120."),
    ("canary-1b-v2-int8", 23, "¿Puedes revisar el deploy de CharioX en Hitu antes de las 14:30?"),
    ("qwen3-asr-0.6b-int8", 0, "Where is Maran Lind right now?"),
    ("qwen3-asr-0.6b-int8", 1, "Open calendar and to do. Then send an email in mail to Miguel at fourteen thirty about the forty two point five zero invoice on GitHub."),
    ("qwen3-asr-0.6b-int8", 2, "Check the browser tab for Choriotz. Then tell Maran the release is ready."),
    ("qwen3-asr-0.6b-int8", 3, "Open calendar and to-do. Then send an email and mail to Miguel at fourteen thirty about the forty-two point five zero invoice on GitHub."),
    ("qwen3-asr-0.6b-int8", 4, "Open calendar and to do, then send an email in mail to Miguel at fourteen thirty about the forty two point five zero invoice on GitHub."),
    ("qwen3-asr-0.6b-int8", 5, ""),
    ("qwen3-asr-0.6b-int8", 6, "A qué hora empieza la reunión mañana."),
    ("qwen3-asr-0.6b-int8", 7, "Hablem a Milly Calendar y avísame a Miel y a Mar en LinkedIn antes de las catorce treinta sobre el presupuesto de cuatrocientos veinticinco euros en Chariots."),
    ("qwen3-asr-0.6b-int8", 8, "Busca el último mensaje en mensajes y guárdala una nota en todo para el viernes."),
    ("qwen3-asr-0.6b-int8", 9, "Habré Miami calentar y avisar a Miguel y a Marlene antes de las 14:30 sobre el presupuesto de 425 euros en chaviones."),
    ("qwen3-asr-0.6b-int8", 10, "Hablem ilegalmente y avisa a Miguel y a Marlen Lynch antes de las catorce treinta sobre el presupuesto de cuatrocientos veinticinco euros en Chariots."),
    ("qwen3-asr-0.6b-int8", 11, "language"),
    ("qwen3-asr-0.6b-int8", 12, "Moneltako kokous alkaa huomenna?"),
    ("qwen3-asr-0.6b-int8", 13, "Avaamai ja kalender ja lähetäbysti maren lintille kello neljätöistä kolmekymmentälaskusta neljä sataa kaksikymmenteviisi euroa harjojaksoveluksessa."),
    ("qwen3-asr-0.6b-int8", 14, "Tarkistaa helsinkiä espoa saatiereot. Lisää muistutustorolistalla kello yhreksen."),
    ("qwen3-asr-0.6b-int8", 15, "Avaamai ja kalenter ja lähetä viesti maren lintille kello neljät on sattolomekymenta lastusta neljä satata kaksi kymenta viisi euroa harjoitsovellussessa."),
    ("qwen3-asr-0.6b-int8", 16, "Avaamain ja kalendarin ja lähetäbijästi maren lintille kello otteen neljätoista kolme kymmena laskusta neljä satakaksi kymmena viisi euroa harjoaksovelluksessa."),
    ("qwen3-asr-0.6b-int8", 17, "language"),
    ("qwen3-asr-0.6b-int8", 18, "Abre el puño de Castilla y Madrid."),
    ("qwen3-asr-0.6b-int8", 19, "Puedes revisar el deploy de Cherry-Ox en GitHub antes de las 14:30."),
    ("qwen3-asr-0.6b-int8", 20, "Envía un email a Marín, Linz, Mail y actualiza el sprint revío en todo y calendar con el Bufig 3142."),
    ("qwen3-asr-0.6b-int8", 21, "Corre el test suite en terminal. Si pasa, greñas cuásner Gémea en Miami."),
    ("qwen3-asr-0.6b-int8", 22, "Envía un email a Marlene Lynch en Mail y acoliza el sprint de video en todo y calentar con el Bugfix tres mil ciento cuarenta."),
    ("qwen3-asr-0.6b-int8", 23, "Puedes revisar el deploy de Cherry X en GitHub antes de las catorce treinta."),
];

fn tokenize_for_wer(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    // Collapse thousands commas between digits ("1,250" -> "1250").
    let chars: Vec<char> = lower.chars().collect();
    let mut cleaned = String::with_capacity(lower.len());
    for (i, &ch) in chars.iter().enumerate() {
        let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
        let next_digit = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
        if ch == ',' && prev_digit && next_digit {
            continue;
        }
        if ch.is_alphanumeric()
            || ch.is_whitespace()
            || ((ch == ':' || ch == '.') && prev_digit && next_digit)
        {
            cleaned.push(ch);
        } else {
            cleaned.push(' ');
        }
    }
    cleaned
        .split_whitespace()
        .map(|w| w.trim_matches(|c| c == ':' || c == '.' || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

fn word_errors(reference: &str, hypothesis: &str) -> usize {
    let r = tokenize_for_wer(reference);
    let h = tokenize_for_wer(hypothesis);
    let m = h.len();
    let mut prev: Vec<usize> = (0..=m).collect();
    for ri in &r {
        let mut curr = vec![0usize; m + 1];
        curr[0] = prev[0] + 1;
        for (j, hj) in h.iter().enumerate() {
            let cost = usize::from(ri != hj);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        prev = curr;
    }
    prev[m]
}

#[test]
fn twenty_prose_sentences_keep_number_words_untouched() {
    assert_eq!(PROSE_MUST_STAY_WORDS.len(), 20);
    for (lang, sentence) in PROSE_MUST_STAY_WORDS {
        let out = format_spoken_digits(sentence);
        assert_eq!(
            out, *sentence,
            "[{lang}] prose number word must stay a word: {sentence:?}"
        );
    }
}

#[test]
fn formats_times_decimals_versions_and_cardinals_in_en_es_fi_mixed() {
    assert_eq!(
        format_spoken_digits(
            "Open Calendar at fourteen thirty about the forty two point five zero invoice on version zero point one point four."
        ),
        "Open Calendar at 14:30 about the 42.50 invoice on version 0.1.4."
    );
    assert_eq!(
        format_spoken_digits(
            "Avisa antes de las catorce treinta sobre el presupuesto de cuatrocientos veinticinco euros y el fallo tres uno cuatro dos."
        ),
        "Avisa antes de las 14:30 sobre el presupuesto de 425 euros y el fallo 3142."
    );
    assert_eq!(
        format_spoken_digits(
            "Lähetä viesti kello 1430 ja siirrä tapaaminen kello 11.00 ajasta kello 1545 aikaan summalle tuhat kaksisataa viisikymmentä euroa."
        ),
        "Lähetä viesti kello 14:30 ja siirrä tapaaminen kello 11:00 ajasta kello 15:45 aikaan summalle 1250 euroa."
    );
    assert_eq!(
        format_spoken_digits("Check contract for €1250 before 1800 tonight."),
        "Check contract for 1250 euros before 18:00 tonight."
    );
    assert_eq!(
        spoken_text(
            "[BLANK_AUDIO] Meet at fourteen thirty about forty two point five zero (music)"
        ),
        "Meet at 14:30 about 42.50"
    );
}

#[test]
fn decimal_fractions_leave_sentence_conjunctions_outside_and_amounts_are_not_clock_times() {
    // Reviewer P2 #2 (English & Spanish through spoken_text): sentence conjunctions stay outside decimal fractions.
    assert_eq!(
        spoken_text("Set it to one point five and save."),
        "Set it to 1.5 and save."
    );
    assert_eq!(
        spoken_text("Compare one point five and two point five."),
        "Compare 1.5 and 2.5."
    );
    assert_eq!(
        spoken_text("Ponlo en uno coma cinco y guarda."),
        "Ponlo en 1.5 y guarda."
    );
    assert_eq!(
        spoken_text("Compara uno punto cinco y dos punto cinco."),
        "Compara 1.5 y 2.5."
    );
    // Genuine Spanish compound fractional number "treinta y cinco" still parses cleanly.
    assert_eq!(
        spoken_text("El valor es cuatro coma treinta y cinco y sigue igual."),
        "El valor es 4.35 y sigue igual."
    );

    // Reviewer P2 #3 (through spoken_text): amounts & budgets after broad cues ("to"/"from"/"by")
    // must become cardinals or remain numeric rather than clock times.
    assert_eq!(
        spoken_text("Increase the budget to five hundred euros."),
        "Increase the budget to 500 euros."
    );
    assert_eq!(
        spoken_text("Increase the budget to 1250 euros."),
        "Increase the budget to 1250 euros."
    );
    assert_eq!(
        spoken_text("Raise the limit from 1100 to 1500 dollars."),
        "Raise the limit from 1100 to 1500 dollars."
    );
    // Genuine clock phrases (including morning military hours without "hours") still format cleanly.
    assert_eq!(
        spoken_text("Meet at nine hundred tomorrow."),
        "Meet at 09:00 tomorrow."
    );
    assert_eq!(
        spoken_text("Meet at zero eight hundred and leave at ten."),
        "Meet at 08:00 and leave at ten."
    );
    assert_eq!(
        spoken_text("Cap the price at five hundred euros."),
        "Cap the price at 500 euros."
    );
    assert_eq!(spoken_text("Stop at five hundred fifty."), "Stop at 550.");
    assert_eq!(
        spoken_text(
            "Meet at fourteen hundred hours and move the sync from eleven to fifteen forty five."
        ),
        "Meet at 14:00 hours and move the sync from eleven to 15:45."
    );
    assert_eq!(
        spoken_text("Check before 1800 tonight."),
        "Check before 18:00 tonight."
    );
}

#[test]
fn clock_minutes_and_sub_hundred_grammar_never_fuse_separate_numbers() {
    // Clock time followed by a new number/scale must keep the minute clean and never steal
    // a word belonging to the following number (EN, ES, FI).
    assert_eq!(
        spoken_text("Meet at fourteen thirty five hundred items."),
        "Meet at 14:30 500 items."
    );
    assert_eq!(
        spoken_text("Meet at fourteen thirty twenty five people came."),
        "Meet at 14:30 twenty five people came."
    );
    assert_eq!(
        spoken_text("Meet at fourteen twenty ten items."),
        "Meet at 14:20 ten items."
    );
    assert_eq!(
        spoken_text("Meet at fourteen thirty thirty items."),
        "Meet at 14:30 thirty items."
    );
    // Ambiguous "<hour> <number> <unit>" ("at nine fifteen people"): leave words as spoken
    // rather than guessing 09:15 vs 09:00 + 15 people.
    assert_eq!(
        spoken_text("Meet at nine fifteen people arrived."),
        "Meet at nine fifteen people arrived."
    );
    assert_eq!(
        spoken_text("Reunión a las nueve quince personas llegaron."),
        "Reunión a las nueve quince personas llegaron."
    );
    assert_eq!(
        spoken_text("Reunión a las nueve treinta y cinco por la mañana."),
        "Reunión a las 09:35 por la mañana."
    );
    assert_eq!(
        spoken_text("Reunión a las nueve quince por la tarde."),
        "Reunión a las 09:15 por la tarde."
    );
    assert_eq!(
        spoken_text("Reunión a las nueve quince por ciento."),
        "Reunión a las nueve quince por ciento."
    );
    assert_eq!(
        spoken_text("Reunión a las catorce treinta y cinco por ciento."),
        "Reunión a las catorce treinta y cinco por ciento."
    );
    assert_eq!(
        spoken_text("Kokous kello yhdeksän viisitoista ihmistä tuli."),
        "Kokous kello yhdeksän viisitoista ihmistä tuli."
    );
    // Adjacent non-combinable numbers never add up ("thirty twenty", "twenty ten", "thirty thirty", "five six").
    assert_eq!(
        spoken_text("Meet at fourteen thirty twenty."),
        "Meet at 14:30 twenty."
    );
    assert_eq!(
        spoken_text("Meet at fourteen five six."),
        "Meet at fourteen five six."
    );
    assert_eq!(
        spoken_text("Reunión a las catorce treinta veinte personas."),
        "Reunión a las 14:30 veinte personas."
    );
    assert_eq!(
        spoken_text("Kokous kello neljätoista kolmekymmentä kaksikymmentä."),
        "Kokous kello 14:30 kaksikymmentä."
    );
    // Existing phrases stay as they are today.
    assert_eq!(spoken_text("twenty twenty"), "twenty twenty");
    assert_eq!(spoken_text("nineteen ninety nine"), "nineteen ninety nine");
    assert_eq!(spoken_text("one hundred thirty five"), "135");
    assert_eq!(spoken_text("thirty five"), "thirty five");
}

#[test]
fn row3142_year_ranges_and_ambiguous_four_digit_numbers_are_not_clock_times() {
    // Year ranges and bare years after general prepositions must never become HH:MM.
    assert_eq!(
        spoken_text("Compare results from 2020 to 2025."),
        "Compare results from 2020 to 2025."
    );
    assert_eq!(
        spoken_text("History from 1945 to 2025."),
        "History from 1945 to 2025."
    );
    assert_eq!(spoken_text("Upgrade to 2026."), "Upgrade to 2026.");
    assert_eq!(
        spoken_text("Supported until 2030."),
        "Supported until 2030."
    );
    assert_eq!(spoken_text("Ship by 2026."), "Ship by 2026.");
    assert_eq!(spoken_text("Around 2020."), "Around 2020.");
    assert_eq!(
        spoken_text("Values range from 1200 to 1500."),
        "Values range from 1200 to 1500."
    );
    // Genuine clock ranges and explicit clock contexts still format as HH:MM.
    assert_eq!(
        spoken_text("Move the Helsinki sync from 1100 to 1545."),
        "Move the Helsinki sync from 11:00 to 15:45."
    );
    assert_eq!(
        spoken_text("Move the call from 0900 to 2030."),
        "Move the call from 09:00 to 20:30."
    );
    assert_eq!(
        spoken_text("Wrap up before 1800 tonight."),
        "Wrap up before 18:00 tonight."
    );
    assert_eq!(
        spoken_text("Meet at 1430 and wrap up before 1800 hours."),
        "Meet at 14:30 and wrap up before 18:00 hours."
    );
}

#[test]
fn all_144_transcripts_have_zero_regressions_and_parakeet_improves_every_language() {
    assert_eq!(CORPUS_144_TRANSCRIPTS.len(), 144);
    let mut parakeet_saved = std::collections::HashMap::<&str, isize>::new();
    for &(model, ridx, hyp) in CORPUS_144_TRANSCRIPTS {
        let (cid, lang, reference) = CORPUS_REFS[ridx];
        let before = word_errors(reference, hyp);
        let ruled = format_spoken_digits(hyp);
        let after = word_errors(reference, &ruled);
        assert!(
            after <= before,
            "regression on {model}/{cid}: before={before} after={after}\n  RAW : {hyp}\n  RULE: {ruled}"
        );
        if model == "parakeet-tdt-0.6b-v3-int8" {
            *parakeet_saved.entry(lang).or_insert(0) += before as isize - after as isize;
        }
    }
    assert!(
        parakeet_saved["en"] >= 19,
        "expected >= 19 EN words fixed on Parakeet, got {}",
        parakeet_saved["en"]
    );
    assert!(
        parakeet_saved["es"] >= 12,
        "expected >= 12 ES words fixed on Parakeet, got {}",
        parakeet_saved["es"]
    );
    assert!(
        parakeet_saved["fi"] >= 7,
        "expected >= 7 FI words fixed on Parakeet, got {}",
        parakeet_saved["fi"]
    );
    assert!(
        parakeet_saved["es-en"] >= 4,
        "expected >= 4 mixed ES-EN words fixed on Parakeet, got {}",
        parakeet_saved["es-en"]
    );
}
