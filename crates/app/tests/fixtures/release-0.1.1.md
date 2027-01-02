Fixes for what you reported on 0.1.0, plus two bigger things: one-click build or buy, and a data folder you can move.

**New**
- **Build:** click Make on a part to switch between building and buying it. The hover shows both costs, leftovers count too, and the finished item is compared with its market price. (#99)
- **Data folder:** move your data anywhere, a USB stick included. Settings > Data and logs > Change folder. (#100)
- **Tables:** resize, move and hide columns. The app remembers your layout. (#89)
- **Contracts:** each contract shows what you give and what you get. (#66)
- **Net worth:** take a wrong point off the chart, and bring it back if you change your mind. (#65)

**Fixed**
- **Windows:** the app needed a Microsoft component that not every PC has. It doesn't any more, and the black window is gone. If it still won't start, send me the log. (#97)
- **Wallet history** saves again for characters with a lot of trades. Refresh your characters once. (#79)
- **jEveAssets import** no longer stops at a negative contract value. If yours was refused, import it again. (#86)
- **Freezes** are shorter after Update on a hub and while sales history downloads. (#98, #68)
- **Icons** for SKINs, blueprints, reactions and relics. (#93)

**Smaller things**
- Assets opens with regions only and remembers what you unfold. (#93)
- Build: All and Clear for Stock, and tooltips that explain Need, Stage, Make and Reason. (#93, #87)
- At 200% size, the left menu scrolls and messages stay readable. (#93, #62)
- Market prices have the same name on every page. (#63)

**Before you update**
- The first start downloads the game data again, about 100 MB.
- 0.1.0 can't open your data after this update. The app makes a backup first.
- Leftovers now count in Build, so Cost and Profit of your plans can change.

**Download**
- Windows: the `.exe`. Put it in a folder of your own, not Program Files. If Windows warns you: More info, Run anyway.
- Mac (Apple Silicon only): unzip and open. macOS will refuse once. Go to System Settings, Privacy & Security, Open Anyway. Then quit, move it to Applications and open it from there. It asks for your keychain password once per new version.
- Linux: the AppImage. `chmod +x`, then run.

The warnings show because the app isn't signed with Apple or Microsoft. The source is all here.

**Feedback:** https://discord.gg/YTbCbuYGR5
