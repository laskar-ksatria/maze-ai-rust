"""Teks acak bahasa Inggris untuk ban berjalan Tukang Pos. truth/category = kunci jawaban (untuk statistik)."""
import json, os, sys
HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.environ.get("SPAM_DATA_DIR", HERE))
import spam_data as D

SPAM = {
    "scam": [
        "Congratulations! Your phone number was drawn as this month's winner of a $2,000 shopping voucher. Reply CLAIM to receive it.",
        "You have an unclaimed cash reward of $750 waiting. Call 0800 555 0199 before midnight to collect.",
        "Hi, I'm stuck abroad and my wallet was stolen. Can you send $300 by gift card? I'll explain later, please hurry.",
        "Grandma, it's me. I'm in trouble and need bail money. Please don't tell Mom, just send $1,500 today.",
        "Your free cruise for two is confirmed! Just pay the $49 port fee to lock in your dates.",
        "Hello friend, I am a lawyer handling an inheritance of $4.5 million left in your family name. Reply for details.",
        "Earn $400 a day liking posts on social media. No experience needed. Message our hiring manager now.",
        "Double your Bitcoin in 48 hours with our trading bot. Send any amount and get twice back, guaranteed.",
        "You've been selected for a government relief grant of $6,000. A small processing fee is required to release it.",
        "This is your landlord, I changed my bank. Please send this month's rent to the new account I'll text you.",
        "Mum, I dropped my phone in the toilet, this is my new number. Can you pay a bill for me? It's urgent.",
        "Lucky draw result: you won a brand new car! To arrange delivery, transfer the registration tax first.",
        "Hey, it's Jake from school! Long time. I'm short on cash for a hospital bill, could you lend me $200?",
        "Investment tip from a millionaire: put $100 in this coin today and retire next year. Join our private group.",
        "We noticed you overpaid your taxes. To receive your refund of $812, send a $25 verification fee.",
        "You are today's 1,000,000th visitor! Claim your prize before someone else does.",
        "Work from home packing envelopes, earn $5,000 a month. Starter kit only $79, order now.",
        "Your parcel contains a gift from a friend overseas. Pay the customs release fee of $180 to receive it.",
        "Dear customer, you won the weekly raffle. Send your full name and $10 activation fee to claim the iPad.",
        "Hi sweetie, I'm the nurse looking after your uncle. He needs money for medicine, please wire it quickly.",
    ],
    "phishing": [
        "Your bank account has been temporarily suspended. Confirm your identity at secure-bank-verify.com to restore access.",
        "We could not deliver your package. Update your shipping address here: parcel-redeliver.info/track",
        "Netflix: your payment failed and your membership will end today. Update your card at netflix-billing-help.net",
        "Apple ID alert: someone tried to sign in from a new device. Verify your account now or it will be locked.",
        "Hi, I accidentally sent my 6-digit login code to your number. Could you forward it to me please?",
        "Your email storage is full. Log in at mail-upgrade-free.com to keep receiving messages.",
        "Security notice: unusual activity on your PayPal. Click the link and enter your password to stop the transfer.",
        "Your toll account has an unpaid balance of $3.80. Pay now to avoid a $50 late fee: toll-pay-now.site",
        "Steam support: your account was reported for trading fraud. Sign in here within 24 hours to appeal.",
        "Your Amazon order #4471 is on hold. Confirm your billing information to release it.",
        "This is IT support. We are upgrading the system, please reply with your username and password.",
        "Free game skins giveaway! Enter your gaming account login at skins-drop-event.xyz to receive 5,000 coins.",
        "Your mobile number won a data bonus. Reply with the verification code you just received to activate it.",
        "Your social security number has been suspended. Call us immediately and confirm your number to avoid arrest.",
        "Your card ending 4021 was charged $899.99. If this wasn't you, cancel here and enter your card details.",
        "Download our new invoice viewer to see your bill: invoice_viewer.apk",
        "Final reminder: your driver's license will be cancelled. Verify your personal details at dmv-renewal-check.com",
        "Your WhatsApp will expire today. Re-verify your account by sending the code we sent you by SMS.",
        "We detected a virus on your phone! Install our security cleaner now to protect your photos.",
        "Your Microsoft 365 password expires in 2 hours. Keep your current password by logging in here.",
        "Bank alert: a new payee was added to your account. Not you? Confirm your PIN to block it.",
        "Your cloud photos will be deleted tomorrow. Log in to save them: photo-backup-restore.net",
    ],
    "promo": [
        "MEGA SALE! Everything 80% off for the next 3 hours only. Shop now before it's gone!",
        "Get 1,000 real followers for just $4.99. Grow your account overnight!",
        "Miracle tea burns belly fat while you sleep. Lose 15 pounds in 10 days, order today!",
        "Unlimited calls and data for $1 a month! Reply YES to subscribe now.",
        "Cheap designer watches, 90% below store price. Limited stock, DM us to order.",
        "Hot singles in your area are waiting to chat. Sign up free tonight!",
        "Exclusive offer just for you: buy 1 get 5 free on all supplements. Use code BIGWIN.",
        "Want a faster phone? Our booster app makes it 300% faster. Download now!",
        "Last chance! Your VIP coupon expires tonight. Click to save $200 on your next order.",
        "Brand new iPhones at wholesale price, no box, cash only. Message for the price list.",
        "Boost your website to the top of Google in 24 hours! SEO packages from $19.",
        "Text WIN to 80888 to receive daily ringtones and wallpapers for only $3 a week.",
    ],
    "gambling": [
        "Spin the slots tonight and get a 300% welcome bonus! Withdraw your winnings instantly.",
        "JACKPOT ALERT: players won $50,000 in the last hour. Your free spins are waiting.",
        "Bet on tonight's match with zero risk, first bet refunded. Join the best sportsbook now.",
        "Online casino with live dealers, 100 free spins on sign up. Play now and win big!",
        "Secret winning pattern for slot games revealed! Join our VIP group to win every day.",
        "Deposit $10, play with $60! Best odds online, instant payouts guaranteed.",
        "Daily lottery tips with 99% accuracy. Subscribe now and never lose again.",
        "Your bonus credits of $25 are ready to use at Royal Spin Casino. Claim before they expire.",
    ],
    "loan": [
        "Need cash fast? Get up to $5,000 approved in 10 minutes, no credit check needed.",
        "Your loan of $3,000 has been pre-approved! Accept today and receive the money in one hour.",
        "Bad credit? No problem. Instant payday loans with just your ID card. Apply now.",
        "Stuck with debt? Consolidate all your loans with one easy payment. Call our advisors today.",
        "Instant cash advance up to $1,000 sent straight to your account. No paperwork, apply in 2 minutes.",
        "Congratulations, your credit limit has been raised to $10,000. Activate it now by confirming your details.",
        "Low interest personal loans for any purpose. Get approved without visiting a bank.",
        "Short on rent this month? Borrow $500 today and pay later. Approval guaranteed.",
    ],
}

HAM = [
    # keluarga
    "Mom, I got an A on my science project!",
    "Dinner is in the oven, just warm it up for five minutes.",
    "Can you pick up your sister from piano practice at 5?",
    "Grandpa wants to video call this weekend, are you free on Sunday?",
    "I left some money on the kitchen table for your bus fare.",
    "Don't forget to feed the cat before you leave.",
    "We're out of milk and eggs, can you grab some on the way home?",
    "Your dad is running late, start eating without him.",
    "Happy birthday! I hid your present somewhere in the living room, good luck finding it.",
    "Remember to take your jacket, it's going to rain later.",
    "I'm proud of you for finishing the race today.",
    "Aunt Lisa is coming over tonight, please tidy your room.",
    "The dentist appointment is moved to Thursday at 4.",
    "Did you lock the front door when you left?",
    "Love you, have a great first day at your new school!",
    # sekolah
    "Is the math test on Friday or Monday?",
    "Can you send me a photo of the homework page? I forgot my book.",
    "Our group presentation is about volcanoes, I'll make the slides.",
    "The library closes early today, let's study at my place instead.",
    "Coach said practice is cancelled because of the storm.",
    "Who's bringing snacks for the class picnic tomorrow?",
    "I finished my part of the essay, can you check the conclusion?",
    "The teacher posted the reading list on the class page.",
    "Field trip forms are due by Wednesday, don't forget your parent's signature.",
    "Want to walk to school together tomorrow?",
    # teman
    "Are we still on for movies tonight?",
    "lol that video you sent is hilarious",
    "ok cool, see you at 7",
    "Thanks for lending me your charger yesterday!",
    "Want to play some games after dinner?",
    "That was such a close match, gg!",
    "I'm at the park by the big fountain, where are you?",
    "Can I borrow your bike this weekend?",
    "Let's order pizza for the party, I'll split the cost with you.",
    "Good luck on your exam, you've got this!",
    "Happy new year! Hope this one is your best yet.",
    "Did you see the new episode? Don't spoil it for me!",
    "My phone is almost dead, I'll call you when I get home.",
    "Sorry I missed your call, I was in the shower.",
    "Congrats on winning the art contest! Your painting was amazing.",
    # pekerjaan
    "The meeting is moved to 2pm, same room.",
    "I've shared the report with you, let me know if anything looks off.",
    "Can you cover my shift on Saturday? I'll take yours next week.",
    "Lunch at the new noodle place?",
    "Reminder: please submit your timesheet by Friday.",
    "The client loved the design, great job everyone.",
    "I'm working from home today, call me if you need anything.",
    "Printer on the second floor is fixed now.",
    "Welcome to the team! Your laptop will be ready on Monday.",
    "Running 10 minutes late, traffic is terrible.",
    # tetangga / komunitas
    "Your package was delivered to my house by mistake, come grab it anytime.",
    "The community garden meeting is this Saturday at 9am.",
    "Water will be shut off tomorrow from 10 to 12 for repairs.",
    "Found a small brown dog near the bakery, is it yours?",
    "Thanks for the cookies, they were delicious!",
    "Trash pickup is on Tuesday this week because of the holiday.",
    # notifikasi resmi (aman)
    "Your verification code is 482913. Never share this code with anyone.",
    "Your order has shipped and will arrive on Thursday.",
    "Payment of $12.50 to City Library was successful.",
    "Your appointment with Dr. Lee is confirmed for Monday at 10:30.",
    "Your ride is arriving in 2 minutes. Look for a blue car.",
    "You have received $40 from Sam. Note: concert tickets.",
    "Reminder: your library books are due in 3 days.",
    "Your table for 4 at Rosie's Kitchen is booked for 7pm tonight.",
    "Flight BA213 is on time. Boarding starts at 18:40, gate 22.",
    "Your package was left at the front door. Thank you for shopping with us.",
    "School notice: classes start one hour late tomorrow due to snow.",
    "Your electricity bill for March is $64.20, due on April 15.",
    # jebakan: kata mirip spam tapi aman
    "I won the raffle at the school fair! It's a giant teddy bear.",
    "Free pizza in the break room, come quick before it's gone!",
    "Click the link I sent in the group chat, it's the photos from the trip.",
    "Can you send me the code for the Wi-Fi? I forgot it.",
    "I transferred the money for the tickets, check your account.",
    "Don't give your bank password to anyone, there are a lot of scams lately.",
    "The prize for the spelling bee is a book voucher, I really want to win it.",
    "My account got locked because I typed the wrong password three times, so annoying.",
    "There's a sale at the bookstore this weekend, want to go?",
    "Lucky me, I found $5 in my old jacket!",
    "Mom, the bank called about the new card you ordered, they said it's ready to pick up.",
    "Urgent: we need more chairs for the party, can you bring two?",
    "Congratulations on your new job! Drinks are on me.",
    "I just got a loan from the library: three new mystery novels.",
    "Our team won the tournament! Celebration at my house tonight.",
    "Please check your email, I sent the invitation for Saturday.",
    "Gift for the teacher: I'll collect $3 from everyone tomorrow.",
    "Game night is on! Bring cards, I'll bring the board games.",
    "Your little brother says he wants pancakes for breakfast.",
]


def main():
    msgs, n = [], 1
    for cat, xs in SPAM.items():
        for t in xs:
            msgs.append({"id": f"r{n:03d}", "text": t, "truth": "spam", "category": cat}); n += 1
    for t in HAM:
        msgs.append({"id": f"r{n:03d}", "text": t, "truth": "ham", "category": "none"}); n += 1
    keys = set()
    for m in msgs:
        assert len(m["text"]) <= 280, m
        assert D.clean_text(m["text"]) == m["text"], m
        k = D.norm_key(m["text"]); assert k not in keys and k not in D.GAME_KEYS, m; keys.add(k)
    out = {"version": 1, "lang": "en", "count": len(msgs),
           "note": "Teks acak untuk ban berjalan Tukang Pos. truth/category adalah kunci jawaban untuk statistik, bukan input model.",
           "messages": msgs}
    json.dump(out, open(os.path.join(HERE, "random_messages_en.json"), "w"), ensure_ascii=False, indent=1)
    from collections import Counter
    print(len(msgs), Counter(m["truth"] for m in msgs), Counter(m["category"] for m in msgs))


main()
