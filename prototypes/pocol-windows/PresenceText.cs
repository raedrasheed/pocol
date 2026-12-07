// Stage 4 PR C1: English and Arabic strings for location sharing (owner decision C1 D5), the first localized texts of
// the Windows wallet; only the new screens use them (D5 delivers the final coordinated wording). The English
// disclosure is DISCLOSURE_EN of the engine (prototypes/pocold/src/node/presence/client.rs) byte for byte, checked by
// deploy/standalone/test_windows_presence_text.py; the Arabic one is a faithful translation of that version 1 text,
// to be reviewed with D5 and the legal review before G3. A material change needs a new disclosure version.
using System;
using System.Collections.Generic;
using System.Globalization;

internal static class PresenceText {
 /// The disclosure version these texts present; consent is sent only for it (and only when the engine asks for it).
 public const int DisclosureVersion=1;
 /// "en" or "ar": Windows' display language decides at start; the switch on the new screens changes it for the session.
 public static string Lang=CultureInfo.CurrentUICulture.TwoLetterISOLanguageName=="ar"?"ar":"en";
 public static bool Arabic{get{return Lang=="ar";}}

 public const string DisclosureEn="Share your miner's network country (optional, off unless you turn it on).\n\nIf you turn this on, while mining is switched on, this device connects about every 10 minutes to observers listed in\nPoCol's signed configuration. Each time, an observer sees this account's miner address together with this device's\npublic IP address, which it uses only to determine the country of your internet connection. Observers keep only the\ncountry: no raw IP address is retained in any PoCol presence record. Your DNS resolver also sees the observer names\nthis device looks up.\n\nThe explorer map then counts your miner in that country, even if it is the only miner there. Block winners and mining\nrewards are public on the blockchain, so anyone may be able to work out that your miner address, and the wallet that\nreceives its rewards, is in that country, especially where few miners are located. They could also keep their own\nrecord of when it appears on and disappears from the map.\n\nAbout once a day, while this is on and mining is switched on, this device also downloads PoCol's observer list over\nHTTPS with no account or miner identifier. That web host (and its CDN) sees your IP address and may log it under its\nown retention.\n\nFor each closed UTC day, PoCol permanently publishes blocks and rewards per country for countries with at least 3\ncontributing miners. With the public block winners, these totals can still help link your miner to its country.\n\nThe country is that of your internet connection, which a VPN, proxy or mobile carrier can change. It is not\nnecessarily where you are. No GPS or precise location is ever used.\n\nRefusing, or turning this off later, does not affect mining, rewards, balances or the wallet in any way. You can turn\nit off at any time; your miner then stops being counted on the live map within about one hour. Daily statistics\nalready published, and copies others have made of earlier maps, are not removed.";

 public const string DisclosureAr="شارك بلد شبكة جهاز التعدين الخاص بك (اختياري، ومتوقف ما لم تقم بتشغيله).\n\nإذا قمت بتشغيل هذا الخيار، فأثناء تشغيل التعدين يتصل هذا الجهاز كل 10 دقائق تقريبًا بالمراقِبين المدرجين في الإعدادات الموقَّعة لشبكة PoCol. وفي كل مرة يرى المراقِب عنوان المُعدِّن الخاص بهذا الحساب مع عنوان IP العام لهذا الجهاز، ولا يستخدمه إلا لتحديد بلد اتصالك بالإنترنت. لا يحتفظ المراقِبون إلا بالبلد: لا يُحفَظ أي عنوان IP خام في أي سجل حضور لدى PoCol. كما يرى محلِّل أسماء النطاقات (DNS) لديك أسماء المراقِبين التي يبحث عنها هذا الجهاز.\n\nبعد ذلك تحتسب خريطة المستكشف جهاز التعدين الخاص بك في ذلك البلد، حتى لو كان المُعدِّن الوحيد فيه. الفائزون بالكتل ومكافآت التعدين علنيون على سلسلة الكتل، لذا قد يتمكن أي شخص من استنتاج أن عنوان المُعدِّن الخاص بك، والمحفظة التي تتلقى مكافآته، موجودان في ذلك البلد، ولا سيما حيث يوجد عدد قليل من المُعدِّنين. ويمكنهم أيضًا الاحتفاظ بسجلهم الخاص لأوقات ظهوره على الخريطة واختفائه منها.\n\nمرة واحدة يوميًا تقريبًا، أثناء تشغيل هذا الخيار وتشغيل التعدين، يقوم هذا الجهاز أيضًا بتنزيل قائمة مراقِبي PoCol عبر HTTPS دون أي معرِّف للحساب أو للمُعدِّن. ويرى خادم الويب ذاك (وشبكة توصيل المحتوى CDN الخاصة به) عنوان IP الخاص بك، وقد يسجّله وفق سياسة الاحتفاظ الخاصة به.\n\nعن كل يوم مكتمل بالتوقيت العالمي المنسَّق (UTC)، تنشر PoCol بصفة دائمة عدد الكتل والمكافآت لكل بلد، للبلدان التي يساهم فيها 3 مُعدِّنين على الأقل. ومع معرفة الفائزين بالكتل علنًا، قد تظل هذه المجاميع تساعد على ربط جهاز التعدين الخاص بك ببلده.\n\nالبلد هو بلد اتصالك بالإنترنت، والذي قد تغيّره شبكة VPN أو خادم وكيل أو مزوِّد خدمة الهاتف المحمول. وليس بالضرورة المكان الذي توجد فيه. لا يُستخدَم أبدًا نظام GPS أو أي موقع دقيق.\n\nرفض هذا الخيار، أو إيقافه لاحقًا، لا يؤثر بأي شكل على التعدين أو المكافآت أو الأرصدة أو المحفظة. يمكنك إيقافه في أي وقت؛ وعندها يتوقف احتساب جهاز التعدين الخاص بك على الخريطة المباشرة خلال ساعة تقريبًا. أما الإحصاءات اليومية المنشورة بالفعل، والنسخ التي احتفظ بها آخرون من الخرائط السابقة، فلا تُحذَف.";

 /// The disclosure in the current language, as paragraphs (the engine's text breaks its lines for a terminal; a
 /// paragraph's line breaks are joined here for display only, the words are unchanged).
 public static List<string> Disclosure(){var o=new List<string>();foreach(string p in (Arabic?DisclosureAr:DisclosureEn).Split(new[]{"\n\n"},StringSplitOptions.None))o.Add(p.Replace("\n"," "));return o;}

 static readonly Dictionary<string,string[]> T=new Dictionary<string,string[]>{
  // {English, Arabic}
  {"title",new[]{"Location sharing","مشاركة الموقع"}},
  {"lang",new[]{"العربية","English"}},
  {"intro",new[]{"Optional: share only your miner's network country with PoCol's observers, while mining is on. Off unless you turn it on.","اختياري: شارك بلد شبكة جهاز التعدين الخاص بك فقط مع مراقِبي PoCol، أثناء تشغيل التعدين. متوقف ما لم تقم بتشغيله."}},
  {"saved",new[]{"Saved choice: ","الاختيار المحفوظ: "}},
  {"saved.on",new[]{"On","مُفعَّل"}},
  {"saved.off",new[]{"Off","متوقف"}},
  {"saved.none",new[]{"Not answered (off)","لم تتم الإجابة (متوقف)"}},
  {"effective",new[]{"Sharing now: ","المشاركة الآن: "}},
  {"effective.yes",new[]{"Yes, the node may check in","نعم، يمكن للعقدة تسجيل الحضور"}},
  {"effective.no",new[]{"No","لا"}},
  {"checkin",new[]{"Check-ins: ","تسجيلات الحضور: "}},
  {"checkin.last",new[]{"last accepted at ","آخر تسجيل مقبول في "}},
  {"checkin.none",new[]{"none accepted yet in this run","لم يُقبل أي تسجيل بعد في هذه الجلسة"}},
  {"checkin.note",new[]{"An open gate alone does not mean your country was shared: only an accepted check-in does.","البوابة المفتوحة وحدها لا تعني أن بلدك قد شورك: فقط تسجيل الحضور المقبول يعني ذلك."}},
  {"unavailable",new[]{"Location sharing is not available in this release. Nothing is shared.","مشاركة الموقع غير متاحة في هذا الإصدار. لا تتم مشاركة أي شيء."}},
  {"config",new[]{"Observer list: ","قائمة المراقِبين: "}},
  {"config.adopted",new[]{"verified, sequence {0}, valid until {1}","مُتحقَّق منها، التسلسل {0}، صالحة حتى {1}"}},
  {"config.expired",new[]{"expired on {1} (sequence {0}); getting a new one","انتهت صلاحيتها في {1} (التسلسل {0})؛ جارٍ الحصول على قائمة جديدة"}},
  {"config.bootstrap",new[]{"the release's built-in list, used only to get a verified one","القائمة المضمَّنة في الإصدار، تُستخدم فقط للحصول على قائمة مُتحقَّق منها"}},
  {"config.none",new[]{"none usable yet","لا توجد قائمة قابلة للاستخدام بعد"}},
  {"config.held",new[]{"Updates from the blockchain wait for a verified download or check-in after this device was offline.","تنتظر التحديثات القادمة من سلسلة الكتل تنزيلًا أو تسجيل حضور مُتحقَّقًا منه بعد أن كان هذا الجهاز غير متصل."}},
  {"download",new[]{"List download: ","تنزيل القائمة: "}},
  {"download.idle",new[]{"idle","في وضع الخمول"}},
  {"download.waiting",new[]{"waiting before the next attempt","بانتظار المحاولة التالية"}},
  {"download.downloading",new[]{"downloading","جارٍ التنزيل"}},
  {"download.cancelled",new[]{"cancelled","أُلغي"}},
  {"download.suspended",new[]{"paused: the download schedule could not be saved, so automatic downloads stop until the app restarts","متوقف مؤقتًا: تعذّر حفظ جدول التنزيل، لذا تتوقف التنزيلات التلقائية حتى يُعاد تشغيل التطبيق"}},
  {"r.mining-key-not-armed",new[]{"Mining is off: nothing is shared or downloaded while mining is off.","التعدين متوقف: لا تتم مشاركة أو تنزيل أي شيء أثناء توقف التعدين."}},
  {"r.not-miner-role",new[]{"This device is wallet only: nothing is shared.","هذا الجهاز محفظة فقط: لا تتم مشاركة أي شيء."}},
  {"r.no-consent",new[]{"Sharing is off.","المشاركة متوقفة."}},
  {"r.record-not-eligible",new[]{"This account is not eligible to mine yet: nothing is shared.","هذا الحساب غير مؤهل للتعدين بعد: لا تتم مشاركة أي شيء."}},
  {"r.withdrawn",new[]{"You turned sharing off in this run.","لقد أوقفت المشاركة في هذه الجلسة."}},
  {"r.consent-storage-not-writable",new[]{"Sharing is paused: the PoCol folder cannot record a later withdrawal (it is read-only or full). Mining and the wallet are not affected.","المشاركة متوقفة مؤقتًا: لا يستطيع مجلد PoCol تسجيل إيقاف لاحق (للقراءة فقط أو ممتلئ). لا يتأثر التعدين ولا المحفظة."}},
  {"r.not-synced",new[]{"Waiting for this node to catch up with the network.","بانتظار أن تلحق هذه العقدة بالشبكة."}},
  {"r.checking-in",new[]{"Checking in with observers.","جارٍ تسجيل الحضور لدى المراقِبين."}},
  {"r.starting",new[]{"Starting.","جارٍ البدء."}},
  {"r.bootstrap",new[]{"Getting a verified observer list.","جارٍ الحصول على قائمة مراقِبين مُتحقَّق منها."}},
  {"r.expired",new[]{"The observer list expired; getting a new one.","انتهت صلاحية قائمة المراقِبين؛ جارٍ الحصول على قائمة جديدة."}},
  {"r.expired-path-ended",new[]{"Waiting for a new observer list.","بانتظار قائمة مراقِبين جديدة."}},
  {"r.other",new[]{"No usable observer list yet.","لا توجد قائمة مراقِبين قابلة للاستخدام بعد."}},
  {"r.failed",new[]{"Location sharing stopped after an internal error. Mining and the wallet are not affected.","توقفت مشاركة الموقع بعد خطأ داخلي. لا يتأثر التعدين ولا المحفظة."}},
  {"incoming.not-private",new[]{"The download folder is not private to your account, so downloaded lists are not read.","مجلد التنزيل ليس خاصًا بحسابك، لذا لا تُقرأ القوائم التي يتم تنزيلها."}},
  {"incoming.cannot-create",new[]{"The download folder could not be created, so downloaded lists are not read.","تعذّر إنشاء مجلد التنزيل، لذا لا تُقرأ القوائم التي يتم تنزيلها."}},
  {"turn-on",new[]{"Turn on sharing…","تشغيل المشاركة…"}},
  {"turn-off",new[]{"Turn off sharing","إيقاف المشاركة"}},
  {"show",new[]{"Read the disclosure","قراءة الإفصاح"}},
  {"import",new[]{"Import observer list…","استيراد قائمة المراقِبين…"}},
  {"import.when",new[]{"Import works only while sharing is active (mining on, sharing on, account eligible).","يعمل الاستيراد فقط أثناء تفعيل المشاركة (التعدين مُشغَّل، والمشاركة مُفعَّلة، والحساب مؤهل)."}},
  {"version",new[]{"This app presents disclosure version {0}, but the node asks for version {1}. Update the app to answer; sharing stays off.","يعرض هذا التطبيق الإصدار {0} من الإفصاح، لكن العقدة تطلب الإصدار {1}. حدِّث التطبيق للإجابة؛ تبقى المشاركة متوقفة."}},
  {"ask.title",new[]{"Share your miner's network country?","هل تريد مشاركة بلد شبكة جهاز التعدين الخاص بك؟"}},
  {"ask.share",new[]{"Share my country","مشاركة بلدي"}},
  {"ask.dont",new[]{"Don't share","عدم المشاركة"}},
  {"ask.later",new[]{"Decide later","القرار لاحقًا"}},
  {"ask.cancel",new[]{"Cancel","إلغاء"}},
  {"ask.none",new[]{"Nothing is selected for you. Closing this window keeps sharing off.","لم يتم اختيار أي شيء نيابةً عنك. إغلاق هذه النافذة يُبقي المشاركة متوقفة."}},
  {"ask.role",new[]{"Choose Share or Don't share to finish switching to Wallet and miner. Cancel or close this window to keep this device wallet only.","اختر المشاركة أو عدم المشاركة لإكمال التحويل إلى محفظة ومُعدِّن. ألغِ أو أغلق هذه النافذة لإبقاء هذا الجهاز محفظة فقط."}},
  {"ask.startup",new[]{"This version of PoCol can share your miner's network country. It stays off until you answer.","يمكن لهذا الإصدار من PoCol مشاركة بلد شبكة جهاز التعدين الخاص بك. تبقى المشاركة متوقفة حتى تجيب."}},
  {"ask.renew",new[]{"The disclosure changed since you agreed. Sharing is off until you answer again.","تغيّر الإفصاح منذ موافقتك. المشاركة متوقفة حتى تجيب مرة أخرى."}},
  {"on.saved",new[]{"Location sharing is on. It runs only while mining is on.","مشاركة الموقع مُفعَّلة. تعمل فقط أثناء تشغيل التعدين."}},
  {"on.failed",new[]{"Location sharing stays off: the choice could not be saved. ","تبقى مشاركة الموقع متوقفة: تعذّر حفظ الاختيار. "}},
  {"off.saved",new[]{"Location sharing is off, and the choice is saved.","مشاركة الموقع متوقفة، وتم حفظ الاختيار."}},
  {"off.partly",new[]{"Location sharing is off. Only part of the choice could be saved, but what was saved keeps sharing off after a restart.","مشاركة الموقع متوقفة. تعذّر حفظ جزء من الاختيار فقط، لكن ما تم حفظه يُبقي المشاركة متوقفة بعد إعادة التشغيل."}},
  {"off.unconfirmed",new[]{"Location sharing is off now, and this app keeps it off until it restarts. The choice was written, but the device could not confirm that it reached storage: if the device crashes or loses power first, it could be lost. After a restart, check that sharing is off, and turn it off again if needed.","مشاركة الموقع متوقفة الآن، ويُبقيها هذا التطبيق متوقفة حتى إعادة تشغيله. تمت كتابة الاختيار، لكن الجهاز لم يتمكن من التأكد من وصوله إلى وحدة التخزين: إذا تعطّل الجهاز أو انقطعت الكهرباء أولًا فقد يضيع. بعد إعادة التشغيل، تحقّق من أن المشاركة متوقفة، وأوقفها مرة أخرى إذا لزم الأمر."}},
  {"off.not-saved",new[]{"Location sharing is off for this run only. The choice could not be saved anywhere, so after a restart sharing could resume if the PoCol folder can be written by then. Fix the folder's permissions, then turn sharing off again. Mining and the wallet are not affected.","مشاركة الموقع متوقفة لهذه الجلسة فقط. تعذّر حفظ الاختيار في أي مكان، لذا قد تُستأنف المشاركة بعد إعادة التشغيل إذا أصبحت الكتابة في مجلد PoCol ممكنة حينها. أصلِح أذونات المجلد، ثم أوقف المشاركة مرة أخرى. لا يتأثر التعدين ولا المحفظة."}},
  {"off.unknown",new[]{"The node did not confirm how the choice was saved. Sharing is off for this run; check it after a restart.","لم تؤكد العقدة كيفية حفظ الاختيار. المشاركة متوقفة لهذه الجلسة؛ تحقّق منها بعد إعادة التشغيل."}},
  {"off.recorded",new[]{"A withdrawal is recorded on this device.","تم تسجيل الإيقاف على هذا الجهاز."}},
  {"review.title",new[]{"Review observer list import","مراجعة استيراد قائمة المراقِبين"}},
  {"review.file",new[]{"File: ","الملف: "}},
  {"review.size",new[]{"Size: {0} bytes","الحجم: {0} بايت"}},
  {"review.sha",new[]{"SHA-256 of the exact bytes that will be submitted:","بصمة SHA-256 للبايتات نفسها التي سيتم إرسالها:"}},
  {"review.unverified",new[]{"NOT VERIFIED — what the file itself claims:","غير مُتحقَّق منه — ما يدّعيه الملف نفسه:"}},
  {"review.claims",new[]{"sequence {0} · issued {1} · valid until {2}","التسلسل {0} · صدر في {1} · صالح حتى {2}"}},
  {"review.noclaims",new[]{"the file shows no readable sequence or dates","لا يُظهر الملف تسلسلًا أو تواريخ قابلة للقراءة"}},
  {"review.how",new[]{"The node checks the signatures, root keys and their rotation, the network, the sequence, the expiry and the revocations before using it. While the node waits for a verified update after being offline, it refuses imports: the administrator's procedure is the only way then. Importing does not turn sharing on.","تتحقق العقدة من التواقيع والمفاتيح الجذرية وتدويرها والشبكة والتسلسل وانتهاء الصلاحية والإلغاءات قبل استخدامها. أثناء انتظار العقدة تحديثًا مُتحقَّقًا منه بعد انقطاعها، ترفض عمليات الاستيراد: إجراء المسؤول هو الطريقة الوحيدة حينها. الاستيراد لا يُشغِّل المشاركة."}},
  {"review.apply",new[]{"Submit for verification","إرسال للتحقق"}},
  {"import.big",new[]{"This file is larger than 65,536 bytes and cannot be an observer list.","هذا الملف أكبر من 65,536 بايت ولا يمكن أن يكون قائمة مراقِبين."}},
  {"import.sent",new[]{"Submitted for verification (SHA-256 {0}). The node decides.","أُرسل للتحقق (SHA-256 ‏{0}). العقدة هي التي تقرر."}},
  {"import.notsent",new[]{"Not submitted: ","لم يُرسل: "}},
  {"import.adopted",new[]{"Imported and verified by the node: observer list sequence {0}.","تم الاستيراد وتحققت منه العقدة: قائمة المراقِبين بالتسلسل {0}."}},
  {"import.held",new[]{"Refused: the node is waiting for a verified update after being offline. Only the administrator's procedure (pocold presence-import --end-hold) can be used now. Nothing changed.","مرفوض: العقدة بانتظار تحديث مُتحقَّق منه بعد انقطاعها. يمكن الآن استخدام إجراء المسؤول فقط (pocold presence-import --end-hold). لم يتغير شيء."}},
  {"import.refused",new[]{"Refused by the node's verification ({0}). Nothing changed.","رفضه تحقق العقدة ({0}). لم يتغير شيء."}},
  {"never",new[]{"Location, IP addresses, observer addresses, tickets and keys are never shown here.","لا تُعرض هنا أبدًا المواقع أو عناوين IP أو عناوين المراقِبين أو التذاكر أو المفاتيح."}},
 };
 public static string S(string key){string[] v;if(!T.TryGetValue(key,out v))return key;return Arabic?v[1]:v[0];}
 public static string F(string key,params object[] a){return string.Format(CultureInfo.InvariantCulture,S(key),a);}
 /// Both texts of a key (tests: every key has an English and an Arabic text).
 public static IEnumerable<KeyValuePair<string,string[]>> All(){return T;}
 /// A UTC date and time for display (invariant digits in both languages).
 public static string When(long unix){return new DateTime(1970,1,1,0,0,0,DateTimeKind.Utc).AddSeconds(unix).ToString("yyyy-MM-dd HH:mm 'UTC'",CultureInfo.InvariantCulture);}
}
