# Open-Delay — Vérifier les changements de la branche v0.2-roadmap

Utilisez un profil OBS de test et des récepteurs RTMP locaux ou privés. Une destination ordinaire peut diffuser publiquement. Désactivez les miroirs avant tout essai sur une plateforme réelle.

## Préparation

1. Exportez vos réglages dans **Paramètres → Données**. Vérifiez que le fichier ne contient ni clé de diffusion ni secret LAN. Conservez les clés secondaires séparément avant une restauration.
2. Dans les destinations, importez le serveur du profil OBS. Comparez son adresse avec celle du profil. Sans serveur explicite, vérifiez que le premier résultat du catalogue ne se présente pas comme votre choix OBS.
3. Lancez le test des serveurs. Le temps en millisecondes mesure la connexion RTMP. Il ne garantit ni le débit soutenu ni l’acceptation de votre clé.
4. Testez les sons dans l’application Windows. Assignez F13 si votre clavier le permet, puis essayez le mode bas niveau dans un jeu. Vérifiez qu’une pression déclenche une seule action. Certains jeux ou fenêtres administrateur peuvent empêcher la détection.

## Diffusion et fin de session

1. Ajoutez deux miroirs de test à une destination principale. Enregistrez leurs paramètres avant de saisir les clés. Choisissez le coffre Windows pour l’un et la session pour l’autre. Après redémarrage, seul le second doit redemander sa clé.
2. Envoyez une scène avec une horloge et du mouvement. Comparez les trois sorties, puis interrompez un récepteur secondaire. La sortie principale doit continuer. Au retour du récepteur, vérifiez que l’image reprend sans rejouer les anciennes scènes.
3. Activez un délai et attendez sa stabilisation. Affichez un repère final, puis arrêtez normalement OBS. Pour un arrêt RTMP confirmé, le tableau de bord et le dock doivent décompter le temps restant. Vérifiez que la dernière image arrive à vitesse normale sur les sorties. Une perte de connexion ambiguë ne déclenche pas ce vidage.
4. Répétez sur des sessions distinctes avec **Couper immédiatement**, puis **Panic** pendant le vidage. Chaque action doit interrompre le vidage en un clic. Testez aussi **Quitter après le vidage** et reconnectez OBS avant la fin. L’application doit rester ouverte.
5. Consultez **Aide → Dernier stream** et le rapport de support. Vérifiez les événements et l’absence de clés avant de partager un rapport.

## Contrôles Windows complémentaires

- Activez un thème de contraste Windows et parcourez au clavier le tableau de bord et le dock. Vérifiez le focus, les états sélectionnés et les jauges.
- Sur une installation de test jetable, vérifiez la mise à jour signée, puis la désinstallation avec suppression des données. Contrôlez l’entrée de démarrage automatique et les fichiers de l’application sans supprimer les fichiers voisins.

Ces scénarios manuels complètent les tests automatisés sur récepteurs simulés. Ils ne constituent pas une certification sur les plateformes publiques.
